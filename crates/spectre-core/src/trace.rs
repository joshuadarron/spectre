//! A record of how each question was handled, for working out afterwards
//! why an answer came out the way it did.
//!
//! One JSON object per question, one line each, in a file per day under the
//! data folder's `traces` directory. It holds what the player said (as
//! text, never audio), can be switched off, and old days are deleted.
//!
//! The copy kept here never leaves the computer. When the player has agreed
//! to sharing, the same record is also handed to `telemetry`, which sends
//! it for evaluation.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::{Days, Local, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::ollama::{ChatMessage, ChatStats};
use crate::paths;
use crate::progress::Progress;
use crate::settings::Settings;

/// How a spoken question was captured.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Heard {
    pub recording_ms: u64,
    /// Passes of the running transcript made while the player was talking.
    pub live_passes: u32,
    /// Time those passes took in all.
    pub live_ms: u64,
    pub transcribe_ms: u64,
}

/// One passage handed to the model.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Passage {
    pub index: usize,
    pub title: String,
    pub section: String,
    pub authority: String,
    pub score: f32,
    pub uri: String,
    pub chars: usize,
    /// Which search found it: "rewritten" or "question".
    pub found_by: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Trace {
    /// Local time the question arrived.
    pub at: String,
    pub game: String,
    pub question: String,
    /// Present when the question was spoken.
    pub heard: Option<Heard>,
    /// What answered: "model", or the computed reply that stepped in
    /// ("evidence table", "checklist", "note", "fresh start").
    pub route: String,
    pub progress_before: Option<Progress>,
    pub progress_after: Option<Progress>,
    /// What the knowledge base was searched for: the player's message
    /// rewritten by the model as a search, when that worked.
    pub search_query: Option<String>,
    pub rewrite_ms: u64,
    pub passages: Vec<Passage>,
    pub model: Option<String>,
    /// Everything sent to the model, system prompt and earlier turns included.
    pub prompt: Vec<ChatMessage>,
    /// The model's reply exactly as it came back.
    pub raw_reply: Option<String>,
    pub stats: Option<ChatStats>,
    /// What was changed between the raw reply and the answer shown.
    pub cleanup: Vec<String>,
    pub answer: Option<String>,
    pub error: Option<String>,
    pub total_ms: u64,
}

impl Trace {
    pub fn start(game: &str, question: &str, heard: Option<Heard>) -> Self {
        Self {
            at: Local::now().format("%Y-%m-%dT%H:%M:%S%.3f%:z").to_string(),
            game: game.to_string(),
            question: question.to_string(),
            heard,
            ..Self::default()
        }
    }
}

pub fn dir() -> Result<PathBuf> {
    paths::traces_dir()
}

fn file_for(day: NaiveDate) -> Result<PathBuf> {
    Ok(dir()?.join(format!("{}.jsonl", day.format("%Y-%m-%d"))))
}

/// Appends a trace to today's file.
pub fn write(trace: &Trace) -> Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file_for(Local::now().date_naive())?)?;
    writeln!(file, "{}", serde_json::to_string(trace)?)?;
    Ok(())
}

/// Deletes the traces that have outlived the player's setting. For every
/// start, whether or not traces are being written: switching them off must
/// not leave what was already recorded, everything the player said
/// included, on disk for good.
pub fn keep_recent(settings: &Settings) -> Result<()> {
    keep_recent_in(&dir()?, settings, Local::now().date_naive())
}

/// Deletes trace files for days more than `trace_days` before `today`.
/// Files that are not named for a day are left alone.
fn keep_recent_in(dir: &Path, settings: &Settings, today: NaiveDate) -> Result<()> {
    let Some(oldest_kept) = today.checked_sub_days(Days::new(settings.trace_days as u64)) else {
        return Ok(());
    };
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let day = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".jsonl"))
            .and_then(|day| NaiveDate::parse_from_str(day, "%Y-%m-%d").ok());
        if day.is_some_and(|day| day < oldest_kept) {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// The newest `count` traces, oldest of them first.
pub fn recent(count: usize) -> Result<Vec<Trace>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir()?)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
        })
        .collect();
    files.sort();
    let mut traces = Vec::new();
    for file in files.iter().rev() {
        let text = std::fs::read_to_string(file)?;
        // A line that does not parse was cut short by a crash; skip it.
        let mut day: Vec<Trace> = text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        day.append(&mut traces);
        traces = day;
        if traces.len() >= count {
            break;
        }
    }
    let skip = traces.len().saturating_sub(count);
    Ok(traces.split_off(skip))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_traces_are_deleted_even_with_tracing_switched_off() {
        let dir = std::env::temp_dir().join(format!("spectre-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["2026-12-01.jsonl", "2026-12-24.jsonl", "2026-12-31.jsonl", "notes.txt"] {
            std::fs::write(dir.join(name), "{}\n").unwrap();
        }
        let today = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let settings = Settings {
            trace_enabled: false,
            trace_days: 7,
            ..Settings::default()
        };
        keep_recent_in(&dir, &settings, today).unwrap();
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["2026-12-24.jsonl", "2026-12-31.jsonl", "notes.txt"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
