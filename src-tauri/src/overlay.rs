//! Overlay Manager: the transparent top-right window and what is sent to it.

use anyhow::{Context, Result};
use serde::Serialize;
use spectre_core::answer::AnswerSource;
use spectre_core::telemetry;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, WebviewUrl, WebviewWindowBuilder,
};

use crate::state::{AppState, Mode};

pub const OVERLAY: &str = "overlay";
pub const SETTINGS: &str = "settings";
const EVENT: &str = "spectre://overlay";

/// Overlay size at scale 1 and distance from the screen edges, in logical
/// pixels.
const WIDTH: f64 = 440.0;
const MAX_HEIGHT: f64 = 860.0;
const MARGIN: f64 = 16.0;
const SCALE_RANGE: (f64, f64) = (0.75, 4.0);

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    Idle,
    Recording,
    Transcribing,
    Thinking,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Info,
    Error,
}

/// Everything the backend tells the overlay.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OverlayEvent {
    Status {
        activity: Activity,
    },
    /// A short message that fades by itself, such as "Didn't catch that".
    Notice {
        level: Level,
        text: String,
    },
    /// What has been heard so far while the player is still talking. The
    /// first one opens a bubble; later ones replace its question text.
    Hearing {
        id: u64,
        text: String,
    },
    /// The player has stopped talking: the bubble stops showing that it is
    /// recording and waits for the reply instead.
    Heard {
        id: u64,
    },
    /// The recording came to nothing: take its bubble away again.
    Dismiss {
        id: u64,
    },
    /// The question as finally understood. Settles the bubble's question
    /// (or opens the bubble, for a typed one); the reply streams in under it.
    Question {
        id: u64,
        text: String,
    },
    /// More answer text for a bubble.
    Token {
        id: u64,
        delta: String,
    },
    Done {
        id: u64,
        text: String,
        sources: Vec<AnswerSource>,
    },
    Failed {
        id: u64,
        error: String,
    },
    /// Settings changed; the overlay should re-read its configuration.
    Reconfigure,
    ToggleVisibility,
}

/// Events raised before the overlay's page has loaded and started listening,
/// kept until it has. Startup problems (a hotkey another program holds, a
/// missing model) are raised exactly then, and would otherwise vanish.
#[derive(Default)]
pub struct Outbox {
    listening: bool,
    waiting: Vec<OverlayEvent>,
}

/// Sends an event to the overlay, or queues it until the overlay is
/// listening. With no overlay (settings-only mode) it is dropped: a failed
/// send is not worth interrupting the pipeline for.
pub fn send(app: &AppHandle, event: OverlayEvent) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if state.mode() != Mode::Assistant {
        return;
    }
    let mut outbox = state.outbox();
    if outbox.listening {
        let _ = app.emit_to(OVERLAY, EVENT, event);
    } else {
        outbox.waiting.push(event);
    }
}

/// Called by the overlay once its listener is registered: delivers what was
/// queued, in order.
pub fn listening(app: &AppHandle) {
    let state = app.state::<AppState>();
    let mut outbox = state.outbox();
    outbox.listening = true;
    for event in outbox.waiting.drain(..) {
        let _ = app.emit_to(OVERLAY, EVENT, event);
    }
}

pub fn notice(app: &AppHandle, level: Level, text: impl Into<String>) {
    send(
        app,
        OverlayEvent::Notice {
            level,
            text: text.into(),
        },
    );
}

/// Sizes the overlay for `scale`, zooms its contents to match and puts it
/// in the top-right corner of the primary display. It never grows past the
/// screen, whatever the scale.
pub fn layout(app: &AppHandle, scale: f64) -> Result<()> {
    let Some(window) = app.get_webview_window(OVERLAY) else {
        return Ok(());
    };
    let scale = if scale.is_finite() {
        scale.clamp(SCALE_RANGE.0, SCALE_RANGE.1)
    } else {
        1.0
    };
    let monitor = app.primary_monitor()?.context("no display found")?;
    let factor = monitor.scale_factor();
    let screen = monitor.size().to_logical::<f64>(factor);
    let origin = monitor.position().to_logical::<f64>(factor);
    let width = (WIDTH * scale).min(screen.width - 2.0 * MARGIN);
    let height = (MAX_HEIGHT * scale).min(screen.height - 2.0 * MARGIN);
    window.set_size(LogicalSize::new(width, height))?;
    window.set_position(LogicalPosition::new(
        origin.x + screen.width - width - MARGIN,
        origin.y + MARGIN,
    ))?;
    window.set_zoom(scale)?;
    let pixels = |logical: f64| (logical * factor).round() as u32;
    telemetry::set_display(
        Some([monitor.size().width, monitor.size().height]),
        Some([pixels(width), pixels(height)]),
    );
    Ok(())
}

/// Tells telemetry the primary display's size. The overlay reports it too
/// when it is laid out; this covers a run that only shows settings.
pub fn report_screen(app: &AppHandle) {
    let Ok(Some(monitor)) = app.primary_monitor() else {
        return;
    };
    telemetry::set_display(Some([monitor.size().width, monitor.size().height]), None);
}

/// Creates the overlay in the top-right corner of the primary display.
///
/// The window is frameless, transparent, always on top and ignores the
/// mouse entirely, so clicks land on the game underneath. It is never given
/// focus, which keeps keyboard input with the game.
pub fn create(app: &AppHandle, scale: f64) -> Result<()> {
    let window = WebviewWindowBuilder::new(app, OVERLAY, WebviewUrl::App("index.html".into()))
        .title("SPECTRE")
        .inner_size(WIDTH, MAX_HEIGHT)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .visible(false)
        .build()
        .context("creating the overlay window")?;
    window.set_ignore_cursor_events(true)?;
    layout(app, scale)?;
    window.show()?;
    Ok(())
}

/// Opens the settings window, or brings it forward if it is already open.
pub fn open_settings(app: &AppHandle) -> Result<()> {
    if let Some(window) = app.get_webview_window(SETTINGS) {
        window.unminimize()?;
        window.set_focus()?;
        return Ok(());
    }
    WebviewWindowBuilder::new(app, SETTINGS, WebviewUrl::App("index.html".into()))
        .title("SPECTRE Settings")
        .inner_size(920.0, 720.0)
        .min_inner_size(720.0, 520.0)
        .build()
        .context("creating the settings window")?;
    Ok(())
}
