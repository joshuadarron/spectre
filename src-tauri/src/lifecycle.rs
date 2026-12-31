//! Lifecycle Manager: the assistant lives exactly as long as the game.

use std::time::Duration;

use serde_json::json;
use spectre_core::process::ProcessWatcher;
use spectre_core::telemetry;
use tauri::{AppHandle, Manager};

use crate::state::AppState;
use crate::voice;

const POLL: Duration = Duration::from_secs(2);
/// How long shutdown waits for Ollama to release its models.
const UNLOAD_TIMEOUT: Duration = Duration::from_secs(3);
/// How long shutdown waits for queued telemetry to be sent. What is not
/// sent in time stays queued for the next start.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(3);

/// Exits the app once the game's process is gone, whether it was closed
/// normally or crashed: either way it is no longer in the process list.
pub fn exit_with_game(app: AppHandle, process_names: Vec<String>) {
    std::thread::spawn(move || {
        let mut processes = ProcessWatcher::new();
        loop {
            std::thread::sleep(POLL);
            if !processes.any_running(&process_names) {
                // Stop listening first, so nothing is captured during shutdown.
                voice::abort_recording(&app);
                app.exit(0);
                return;
            }
        }
    });
}

/// Releases everything held outside this process. Runs once, on exit.
pub fn shutdown(app: &AppHandle) {
    voice::abort_recording(app);
    let state = app.state::<AppState>();
    let settings = state.settings();
    let ollama = state.answerer().ollama().clone();
    // Hand the VRAM back to the game (or the desktop) straight away rather
    // than leaving the models loaded until Ollama's own timeout.
    telemetry::event(
        "app_stopped",
        json!({ "session_secs": telemetry::session_secs() }),
    );
    tauri::async_runtime::block_on(async {
        let unload = async {
            let _ = ollama.unload(&settings.chat_model).await;
            let _ = ollama.unload(&settings.embedding_model).await;
        };
        // Side by side, so the two waits do not add up.
        let _ = tokio::join!(
            tokio::time::timeout(UNLOAD_TIMEOUT, unload),
            telemetry::flush(FLUSH_TIMEOUT),
        );
    });
    let child = state
        .ollama_child
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();
    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }
}
