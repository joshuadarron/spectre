//! User preferences, stored as JSON in the data folder.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::paths;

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
        }
    }
}

impl Settings {
    /// Loads settings, falling back to defaults when the file is missing.
    /// A file that exists but cannot be parsed is an error: silently
    /// replacing someone's preferences would be worse than saying so.
    pub fn load() -> Result<Self> {
        let path = paths::settings_file()?;
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("{} is not valid settings JSON", path.display())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = paths::settings_file()?;
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_settings_file_from_before_the_sharing_question_has_no_answer() {
        let old: Settings =
            serde_json::from_str(r#"{"game":"phasmophobia","hotkey":"F8"}"#).unwrap();
        assert_eq!(old.hotkey, "F8");
        assert_eq!(old.share_usage, None);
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
