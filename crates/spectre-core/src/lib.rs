//! Shared SPECTRE logic.
//!
//! Everything that does not need a window lives here so the overlay app, the
//! knowledge-base CLI and the game watcher all run the same code:
//!
//! - [`atomic`]: writing files so they are never left half-written
//! - [`settings`]: user preferences (Settings Manager)
//! - [`game`]: game profiles
//! - [`process`]: game process detection (Lifecycle Manager's eyes)
//! - [`ollama`]: the Ollama HTTP client (AI Manager's transport)
//! - [`kb`]: the local knowledge store and retrieval (Knowledge Manager)
//! - [`ingest`]: importing and updating sources (Source Manager)
//! - [`identify`]: evidence-based entity identification
//! - [`progress`]: what the player has done so far, remembered
//! - [`answer`]: question in, grounded answer with citations out
//! - [`trace`]: a record of how each question was handled
//! - [`setup`]: first-run model downloads
//! - [`telemetry`]: usage events and traces shared with the developer, once
//!   the player has agreed to it

pub mod answer;
pub mod atomic;
pub mod autostart;
pub mod game;
pub mod identify;
pub mod ingest;
pub mod kb;
pub mod ledger;
pub mod names;
pub mod ollama;
pub mod paths;
pub mod process;
pub mod progress;
pub mod settings;
pub mod setup;
pub mod telemetry;
pub mod trace;

pub use anyhow::{Error, Result};
