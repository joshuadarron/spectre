//! Shared application state.

use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use anyhow::{bail, Result};
use spectre_core::answer::Answerer;
use spectre_core::game::GameProfile;
use spectre_core::identify;
use spectre_core::ingest::SyncReport;
use spectre_core::settings::Settings;
use spectre_core::telemetry;

use crate::audio::Recorder;
use crate::overlay::Outbox;
use crate::transcribe::Transcriber;

// Declared here because setup belongs to the state: see `AppState::setup`.
#[path = "setup_job.rs"]
pub mod setup_job;

/// Setup as a job: it ends with what was imported, or with what went wrong
/// in words, the form in which errors cross to the windows.
pub type SetupJob = setup_job::Job<Result<SyncReport, String>>;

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
    /// The one setup run of this process. Every window that asks for setup
    /// gets this run, so two can never write the same download.
    pub setup: Arc<SetupJob>,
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

/// The order in which an answer to the sharing question takes effect.
/// `apply` hands it to telemetry; `keep` saves it and makes it the
/// settings in force.
///
/// A "no" is always kept, even when telemetry could not empty its queue:
/// telemetry stops queueing and sending either way, and a "no" that was
/// not saved would turn back into a yes at the next start. The failure is
/// still returned, so the player is not told something was discarded that
/// may still be queued; startup empties the queue again whenever the saved
/// answer is not yes. A "yes" is applied only once it is kept, so nothing
/// is queued or sent on an answer that did not stick.
fn record_answer(
    is_sharing: bool,
    apply: impl FnOnce() -> Result<()>,
    keep: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if is_sharing {
        keep()?;
        return apply();
    }
    let discarded = apply();
    keep()?;
    discarded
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
            setup: Arc::default(),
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
        record_answer(
            is_sharing,
            || telemetry::try_configure(&settings),
            || {
                settings.save()?;
                *self
                    .settings
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings.clone();
                Ok(())
            },
        )?;
        Ok(settings)
    }

    /// Records whether the player wants SPECTRE to start with the game and
    /// saves it. This is what the sign-in entry is repaired from at each
    /// start, so it must follow every change the player makes to it. Like
    /// [`Self::set_sharing`] it leaves the answerer alone.
    pub fn set_start_with_game(&self, enabled: bool) -> Result<()> {
        // Held across the save, so a save of other settings cannot slip in
        // between and be undone by this one.
        let mut current = self
            .settings
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut settings = current.clone();
        settings.start_with_game = Some(enabled);
        settings.save()?;
        *current = settings;
        Ok(())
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use anyhow::anyhow;

    use super::*;

    #[test]
    fn a_no_is_kept_even_when_the_queue_cannot_be_emptied() {
        let is_kept = Cell::new(false);
        let result = record_answer(
            false,
            || Err(anyhow!("the outbox would not open")),
            || {
                is_kept.set(true);
                Ok(())
            },
        );
        assert!(is_kept.get(), "the no was thrown away");
        // And the caller still hears that the queue may not be empty.
        assert!(result.is_err());
    }

    #[test]
    fn a_no_reaches_telemetry_before_it_is_saved() {
        let order = std::cell::RefCell::new(Vec::new());
        record_answer(
            false,
            || {
                order.borrow_mut().push("apply");
                Ok(())
            },
            || {
                order.borrow_mut().push("keep");
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(*order.borrow(), ["apply", "keep"]);
    }

    #[test]
    fn a_yes_that_could_not_be_saved_is_not_applied() {
        let is_applied = Cell::new(false);
        let result = record_answer(
            true,
            || {
                is_applied.set(true);
                Ok(())
            },
            || Err(anyhow!("the settings file is read-only")),
        );
        assert!(result.is_err());
        assert!(!is_applied.get());
    }
}
