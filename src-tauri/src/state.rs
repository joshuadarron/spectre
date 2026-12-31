//! Shared application state.

use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use anyhow::{bail, Result};
use spectre_core::answer::Answerer;
use spectre_core::game::GameProfile;
use spectre_core::identify;
use spectre_core::settings::Settings;
use spectre_core::telemetry;

use crate::audio::Recorder;
use crate::overlay::Outbox;
use crate::transcribe::Transcriber;

/// What the process is running as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The full assistant: overlay, hotkey, voice. Tied to the game's lifetime.
    Assistant,
    /// Only the settings window. No overlay, no hotkey, no microphone.
    SettingsOnly,
}

/// What the voice pipeline is doing. Only one question is handled at a time.
pub enum Phase {
    Idle,
    Recording {
        recorder: Recorder,
        generation: u64,
    },
    /// Transcribing or answering.
    Busy,
}

pub struct AppState {
    /// True once the overlay, hotkey and voice pipeline are running. A
    /// settings-only process becomes the assistant when the game starts.
    assistant: AtomicBool,
    /// True when the shortcuts are only held while the game has focus.
    pub hotkeys_follow_focus: AtomicBool,
    pub profile: GameProfile,
    settings: RwLock<Settings>,
    answerer: RwLock<Arc<Answerer>>,
    phase: Mutex<Phase>,
    outbox: Mutex<Outbox>,
    transcriber: Mutex<Option<(String, Arc<Transcriber>)>>,
    /// Set when this process started Ollama itself, so it can stop it again.
    pub ollama_child: Mutex<Option<Child>>,
    counter: AtomicU64,
    /// Passes of the running transcript made during the current recording.
    pub live_passes: AtomicU64,
    /// Time those passes have taken, in milliseconds.
    pub live_ms: AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A poisoned lock only means another thread panicked while holding it;
    // the state behind it is still the best there is.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl AppState {
    pub fn new(mode: Mode, settings: Settings, profile: GameProfile) -> Result<Self> {
        let answerer = Arc::new(Answerer::new(&settings, profile.clone())?);
        Ok(Self {
            assistant: AtomicBool::new(mode == Mode::Assistant),
            hotkeys_follow_focus: AtomicBool::new(false),
            profile,
            settings: RwLock::new(settings),
            answerer: RwLock::new(answerer),
            phase: Mutex::new(Phase::Idle),
            outbox: Mutex::new(Outbox::default()),
            transcriber: Mutex::new(None),
            ollama_child: Mutex::new(None),
            counter: AtomicU64::new(1),
            live_passes: AtomicU64::new(0),
            live_ms: AtomicU64::new(0),
        })
    }

    pub fn mode(&self) -> Mode {
        if self.assistant.load(Ordering::Acquire) {
            Mode::Assistant
        } else {
            Mode::SettingsOnly
        }
    }

    /// Marks this process as the assistant. Returns false if it already was.
    pub fn become_assistant(&self) -> bool {
        !self.assistant.swap(true, Ordering::AcqRel)
    }

    pub fn settings(&self) -> Settings {
        self.settings
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn answerer(&self) -> Arc<Answerer> {
        self.answerer
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Saves new settings and rebuilds what depends on them.
    pub fn replace_settings(&self, settings: Settings) -> Result<()> {
        if settings.game != self.profile.id {
            bail!("changing the game takes effect the next time SPECTRE starts");
        }
        // The same play session goes on, so what was noted carries over as
        // it stands instead of being read back from disk as an old session's.
        let answerer =
            Arc::new(Answerer::new(&settings, self.profile.clone())?.continuing(&self.answerer()));
        settings.save()?;
        *self
            .answerer
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = answerer;
        *self
            .settings
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings.clone();
        telemetry::configure(&settings);
        Ok(())
    }

    /// Records the player's answer to the sharing question and saves it.
    /// Unlike [`Self::replace_settings`] this leaves the answerer alone, so
    /// answering does not cost the conversation its memory.
    pub fn set_sharing(&self, is_sharing: bool) -> Result<Settings> {
        let mut settings = self.settings();
        settings.share_usage = Some(is_sharing);
        settings.save()?;
        *self
            .settings
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings.clone();
        // Applied at once: a "no" stops the sender and empties the outbox.
        telemetry::configure(&settings);
        Ok(settings)
    }

    pub fn phase(&self) -> MutexGuard<'_, Phase> {
        lock(&self.phase)
    }

    pub fn outbox(&self) -> MutexGuard<'_, Outbox> {
        lock(&self.outbox)
    }

    /// A fresh id for a message or a recording.
    pub fn next_id(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::Relaxed)
    }

    /// The loaded whisper model, loading it on first use or when the
    /// configured model changed.
    pub fn transcriber(&self) -> Result<Arc<Transcriber>> {
        let settings = self.settings();
        let mut slot = lock(&self.transcriber);
        if let Some((model, transcriber)) = slot.as_ref() {
            if *model == settings.whisper_model {
                return Ok(transcriber.clone());
            }
        }
        let path = settings.whisper_model_path()?;
        if !path.is_file() {
            bail!(
                "The speech model '{}' is not downloaded yet. Open SPECTRE settings and run setup.",
                settings.whisper_model
            );
        }
        let transcriber = Arc::new(Transcriber::load(&path)?);
        *slot = Some((settings.whisper_model.clone(), transcriber.clone()));
        Ok(transcriber)
    }

    /// Vocabulary hint for speech recognition: the profile's glossary plus
    /// every entity name the knowledge base knows (ghost names).
    pub fn speech_prompt(&self) -> String {
        let mut terms = self.profile.glossary.clone();
        if let Some(identification) = &self.profile.identification {
            if let Ok(table) = identify::table(&self.answerer().kb.store, identification) {
                terms.extend(table.into_iter().map(|entry| entry.entity));
            }
        }
        if terms.is_empty() {
            String::new()
        } else {
            format!("{} terms: {}.", self.profile.name, terms.join(", "))
        }
    }
}
