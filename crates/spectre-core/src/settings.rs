//! User preferences, stored as JSON in the data folder.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::{atomic, paths};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingMode {
    /// Record while the hotkey is held.
    PushToTalk,
    /// Press once to start, again (or fall silent) to stop.
    Toggle,
}

/// Colours of the settings window and the overlay.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// The default: the overlay sits on a game, so it never follows the
    /// system theme.
    #[default]
    Dark,
    Light,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Id of the active game profile.
    pub game: String,
    /// Global shortcut that starts recording, in Tauri accelerator syntax.
    pub hotkey: String,
    /// Global shortcut that hides or shows the overlay. Empty disables it.
    pub toggle_overlay_hotkey: String,
    pub recording_mode: RecordingMode,
    /// Hard stop for a single recording.
    pub max_recording_secs: u32,
    /// In toggle mode, stop after this much silence once speech was heard.
    /// Zero disables automatic stopping.
    pub silence_stop_ms: u32,
    /// Input device name. Empty means the system default.
    pub input_device: String,

    pub ollama_url: String,
    pub chat_model: String,
    pub embedding_model: String,
    /// whisper.cpp model name, as in `ggml-<name>.bin`.
    pub whisper_model: String,
    /// Spoken language, or "auto".
    pub language: String,
    pub whisper_threads: u32,
    /// Load the speech and language models when the game starts, so the
    /// first answer is fast, at the cost of holding memory all session.
    pub preload_models: bool,

    /// How many knowledge chunks are handed to the model.
    pub top_k: usize,
    /// How many exchanges the model remembers. The overlay shows exactly
    /// these; older ones fade out as they leave the model's memory.
    pub max_messages: usize,
    /// How large the overlay is drawn; 1.0 is the compact size.
    pub overlay_scale: f64,
    /// How long the overlay stays up after an answer before fading away.
    /// The hide-overlay hotkey brings it back and keeps it up.
    pub overlay_linger_secs: u32,
    /// Dark or light, for both windows.
    pub theme: Theme,
    /// Keep a record of how each question was handled, in the data
    /// folder's `traces` directory.
    pub trace_enabled: bool,
    /// Days of traces to keep.
    pub trace_days: u32,
    /// The game version you are playing, when you want answers pinned to it.
    /// Empty means "latest known".
    pub game_version: String,
    /// Whether usage and each question's trace are shared with the
    /// developer. `None` until the player has been asked, which is also
    /// what a settings file from before the question existed loads as:
    /// nothing is sent until this is `Some(true)`.
    pub share_usage: Option<bool>,
    /// Whether SPECTRE starts with the game. `None` until it has been
    /// chosen, by first setup or by the player. The sign-in entry itself
    /// lives in the registry, where an installer can remove it; this is
    /// what it is repaired from at each start (see `autostart::plan`).
    pub start_with_game: Option<bool>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            game: "phasmophobia".into(),
            hotkey: "F9".into(),
            toggle_overlay_hotkey: "F10".into(),
            recording_mode: RecordingMode::PushToTalk,
            max_recording_secs: 30,
            silence_stop_ms: 1500,
            input_device: String::new(),
            ollama_url: "http://127.0.0.1:11434".into(),
            chat_model: "qwen3.5:4b".into(),
            embedding_model: "nomic-embed-text".into(),
            whisper_model: "base.en".into(),
            language: "en".into(),
            whisper_threads: 8,
            preload_models: true,
            top_k: 6,
            max_messages: 4,
            overlay_scale: 1.0,
            overlay_linger_secs: 8,
            theme: Theme::Dark,
            trace_enabled: true,
            trace_days: 7,
            game_version: String::new(),
            share_usage: None,
            start_with_game: None,
        }
    }
}

impl Settings {
    /// Loads settings, falling back to defaults when the file is missing.
    ///
    /// A file that exists but cannot be parsed (a save cut short, a slip
    /// while editing by hand) must not stop the program: the last good copy
    /// is used instead, or the defaults when there is none. The damaged file
    /// is set aside next to it rather than discarded, and a notice says so.
    pub fn load() -> Result<Self> {
        Self::load_from(&paths::settings_file()?)
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&paths::settings_file()?)
    }

    fn load_from(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // An interrupted first save, or a deleted file, with a copy
                // still there: the copy is what the player last chose.
                return Ok(Self::read_last_good(path).unwrap_or_default());
            }
            // Not valid UTF-8 is a damaged file like any other.
            Err(err) if err.kind() == std::io::ErrorKind::InvalidData => String::new(),
            Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(settings) => {
                // Covers files saved before the copy existed and files
                // edited by hand. Best effort: the settings loaded fine.
                let last_good = last_good_path(path);
                if std::fs::read_to_string(&last_good).ok().as_deref() != Some(text.as_str()) {
                    let _ = atomic::write(&last_good, &text);
                }
                Ok(settings)
            }
            Err(err) => {
                let damaged = damaged_path(path);
                let kept = std::fs::copy(path, &damaged).is_ok();
                let fallback = Self::read_last_good(path);
                eprintln!(
                    "settings: {} is not valid settings JSON ({err}); using {}{}",
                    path.display(),
                    if fallback.is_some() {
                        "the last good copy"
                    } else {
                        "the default settings"
                    },
                    if kept {
                        format!(". The damaged file was kept as {}", damaged.display())
                    } else {
                        String::new()
                    },
                );
                Ok(fallback.unwrap_or_default())
            }
        }
    }

    fn read_last_good(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(last_good_path(path)).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn save_to(&self, path: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        atomic::write(path, &text)?;
        // The settings are saved; failing to refresh the copy is not a
        // failed save, and the next load refreshes it.
        let _ = atomic::write(&last_good_path(path), &text);
        Ok(())
    }

    /// The names of the settings that differ between `self` and `other`,
    /// for reporting that a setting changed without reporting its value.
    pub fn changed_keys(&self, other: &Settings) -> Vec<String> {
        let (Ok(serde_json::Value::Object(mine)), Ok(serde_json::Value::Object(theirs))) =
            (serde_json::to_value(self), serde_json::to_value(other))
        else {
            return Vec::new();
        };
        mine.iter()
            .filter(|(key, value)| theirs.get(*key) != Some(value))
            .map(|(key, _)| key.clone())
            .collect()
    }

    pub fn whisper_model_path(&self) -> Result<std::path::PathBuf> {
        Ok(paths::models_dir()?.join(format!("ggml-{}.bin", self.whisper_model)))
    }
}

/// The copy of the settings as they were last saved or loaded intact.
fn last_good_path(path: &Path) -> PathBuf {
    with_suffix(path, ".last-good")
}

/// Where a file that could not be parsed is set aside.
fn damaged_path(path: &Path) -> PathBuf {
    with_suffix(path, ".damaged")
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_settings_file() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("spectre-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("settings.json")
    }

    fn with_hotkey(hotkey: &str) -> Settings {
        Settings {
            hotkey: hotkey.into(),
            ..Settings::default()
        }
    }

    #[test]
    fn a_missing_file_loads_the_defaults() {
        let path = temp_settings_file();
        assert_eq!(Settings::load_from(&path).unwrap().hotkey, "F9");
        assert!(!path.exists());
    }

    #[test]
    fn a_save_cut_short_falls_back_to_the_last_saved_settings() {
        let path = temp_settings_file();
        with_hotkey("F8").save_to(&path).unwrap();
        for damage in ["", r#"{"game":"phasmophobia","hotk"#] {
            std::fs::write(&path, damage).unwrap();
            assert_eq!(Settings::load_from(&path).unwrap().hotkey, "F8");
        }
        // What was in the file is kept for the player to look at.
        assert!(damaged_path(&path).is_file());
    }

    #[test]
    fn a_damaged_file_with_no_copy_loads_the_defaults() {
        let path = temp_settings_file();
        std::fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        let settings = Settings::load_from(&path).unwrap();
        assert_eq!(settings.hotkey, "F9");
        // Nothing may be shared on the strength of a file nobody could read.
        assert_eq!(settings.share_usage, None);
    }

    #[test]
    fn loading_an_intact_file_refreshes_the_last_good_copy() {
        let path = temp_settings_file();
        std::fs::write(&path, r#"{"hotkey":"F7"}"#).unwrap();
        assert_eq!(Settings::load_from(&path).unwrap().hotkey, "F7");
        std::fs::write(&path, "{").unwrap();
        assert_eq!(Settings::load_from(&path).unwrap().hotkey, "F7");
    }

    #[test]
    fn saving_over_a_damaged_file_makes_it_good_again() {
        let path = temp_settings_file();
        std::fs::write(&path, "{").unwrap();
        with_hotkey("F6").save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path).unwrap().hotkey, "F6");
    }

    #[test]
    fn a_settings_file_from_before_the_sharing_question_has_no_answer() {
        let old: Settings =
            serde_json::from_str(r#"{"game":"phasmophobia","hotkey":"F8"}"#).unwrap();
        assert_eq!(old.hotkey, "F8");
        assert_eq!(old.share_usage, None);
    }

    #[test]
    fn a_settings_file_from_before_the_autostart_setting_has_no_choice() {
        let old: Settings = serde_json::from_str(r#"{"hotkey":"F8"}"#).unwrap();
        assert_eq!(old.start_with_game, None);
        let path = temp_settings_file();
        Settings {
            start_with_game: Some(false),
            ..Settings::default()
        }
        .save_to(&path)
        .unwrap();
        // "Off" must come back as off, not as never chosen.
        assert_eq!(
            Settings::load_from(&path).unwrap().start_with_game,
            Some(false)
        );
    }

    #[test]
    fn names_the_settings_that_changed() {
        let before = Settings::default();
        let after = Settings {
            hotkey: "F8".into(),
            share_usage: Some(true),
            ..Settings::default()
        };
        assert_eq!(before.changed_keys(&after), vec!["hotkey", "share_usage"]);
        assert!(before.changed_keys(&before).is_empty());
    }
}
