//! Commands the windows can call. Errors cross to the frontend as strings.

use std::future::Future;
use std::time::Instant;

use serde::Serialize;
use serde_json::json;
use spectre_core::answer::Answer;
use spectre_core::game::Category;
use spectre_core::ingest::{self, AddOptions, SyncReport};
use spectre_core::kb::store::{SourceRow, Stats};
use spectre_core::kb::{Document, Ingested};
use spectre_core::process::ProcessWatcher;
use spectre_core::settings::Settings;
use spectre_core::telemetry::{self, posthog};
use spectre_core::{autostart, setup};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::overlay::{self, OverlayEvent, SETTINGS};
use crate::state::{AppState, Mode};
use crate::{audio, hotkey, voice};

type CommandResult<T> = Result<T, String>;

fn text(err: anyhow::Error) -> String {
    format!("{err:#}")
}

/// Progress lines for long-running work, shown in the settings window.
fn progress(app: &AppHandle) -> impl FnMut(&str) + Send + 'static {
    let app = app.clone();
    move |line: &str| {
        let _ = app.emit_to(SETTINGS, "spectre://progress", line.to_string());
    }
}

/// Progress lines of the setup job. They are also kept with the job, so a
/// settings window opened while setup runs has something to show at once.
fn setup_progress(app: &AppHandle) -> impl FnMut(&str) + Send + 'static {
    let app = app.clone();
    move |line: &str| {
        app.state::<AppState>().setup.note_progress(line);
        let _ = app.emit_to(SETTINGS, "spectre://progress", line.to_string());
    }
}

#[derive(Serialize)]
pub struct OverlayConfig {
    hotkey: String,
    toggle_overlay_hotkey: String,
    recording_mode: spectre_core::settings::RecordingMode,
    max_messages: usize,
    /// Seconds the overlay stays up after an answer before fading.
    linger_secs: u32,
    theme: spectre_core::settings::Theme,
    game: String,
}

#[tauri::command]
pub fn overlay_config(state: State<'_, AppState>) -> OverlayConfig {
    let settings = state.settings();
    OverlayConfig {
        hotkey: settings.hotkey,
        toggle_overlay_hotkey: settings.toggle_overlay_hotkey,
        recording_mode: settings.recording_mode,
        max_messages: settings.max_messages.max(1),
        linger_secs: settings.overlay_linger_secs.max(1),
        theme: settings.theme,
        game: state.profile.name.clone(),
    }
}

/// The overlay calls this once it is listening for events.
#[tauri::command]
pub fn overlay_ready(app: AppHandle) {
    overlay::listening(&app);
}

#[derive(Serialize)]
pub struct AppInfo {
    game: String,
    categories: Vec<Category>,
    /// False when only the settings window is running.
    assistant_running: bool,
    version: &'static str,
    /// Where SPECTRE keeps its files, and the traces among them.
    data_dir: String,
    trace_dir: String,
}

fn shown(path: anyhow::Result<std::path::PathBuf>) -> String {
    path.map(|path| path.display().to_string())
        .unwrap_or_default()
}

#[tauri::command]
pub fn app_info(state: State<'_, AppState>) -> AppInfo {
    AppInfo {
        game: state.profile.name.clone(),
        categories: state.profile.categories.clone(),
        assistant_running: state.mode() == Mode::Assistant,
        version: env!("CARGO_PKG_VERSION"),
        data_dir: shown(spectre_core::paths::data_dir()),
        trace_dir: shown(spectre_core::trace::dir()),
    }
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    state.settings()
}

/// Saves settings. In assistant mode the hotkeys are re-registered first, so
/// an unusable shortcut is rejected instead of being saved.
#[tauri::command]
pub fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    mut settings: Settings,
) -> CommandResult<()> {
    if settings.hotkey.trim().is_empty() {
        return Err("the talk hotkey cannot be empty".into());
    }
    let previous = state.settings();
    keep_own_choices(&mut settings, &previous);
    let changed = previous.changed_keys(&settings);
    let assistant = state.mode() == Mode::Assistant;
    if assistant {
        if let Err(err) = hotkey::register(&app, &settings) {
            // Put the working shortcuts back before reporting the problem.
            let _ = hotkey::register(&app, &state.settings());
            hotkey::release_unless_game_focused(&app);
            return Err(text(err));
        }
    }
    let scale = settings.overlay_scale;
    state.replace_settings(settings).map_err(text)?;
    if assistant {
        hotkey::release_unless_game_focused(&app);
        overlay::layout(&app, scale).map_err(text)?;
    }
    overlay::send(&app, OverlayEvent::Reconfigure);
    if !changed.is_empty() {
        // Which settings, never what they were set to: some hold device
        // names and addresses.
        telemetry::event("settings_changed", json!({ "keys": changed }));
    }
    Ok(())
}

/// Two choices are each changed by their own command and saved the moment
/// they are made: the answer to the sharing question (`set_sharing`) and
/// "start with the game" (`set_autostart`). A settings form that was loaded
/// before such a change still holds the old value, so saving the form keeps
/// what is stored instead of putting the old value back.
fn keep_own_choices(incoming: &mut Settings, stored: &Settings) {
    incoming.share_usage = stored.share_usage;
    incoming.start_with_game = stored.start_with_game;
}

/// What is present and what is missing, and whether setup is at work on it.
#[derive(Serialize)]
pub struct SetupState {
    #[serde(flatten)]
    status: setup::Status,
    /// True while the setup job runs, whichever window started it.
    setup_running: bool,
    /// The running job's last progress line.
    setup_progress: Option<String>,
}

#[tauri::command]
pub async fn setup_status(state: State<'_, AppState>) -> CommandResult<SetupState> {
    let status = setup::status(&state.settings()).await.map_err(text)?;
    Ok(SetupState {
        status,
        setup_running: state.setup.is_running(),
        setup_progress: state.setup.progress(),
    })
}

/// Gets everything SPECTRE needs onto this computer: Ollama itself, the
/// models, and the game's default sources. The first time it succeeds,
/// SPECTRE is also set to start with the game.
///
/// Setup is one job per process. Calling this while it runs starts nothing:
/// the caller waits for the run in progress and gets its result.
#[tauri::command]
pub async fn run_setup(app: AppHandle, state: State<'_, AppState>) -> CommandResult<SyncReport> {
    let job = state.setup.clone();
    job.run(|| setup_run(app))
        .await
        .unwrap_or_else(|| Err("Setup stopped unexpectedly. Run setup again.".into()))
}

/// One run of setup, from start to finish. Only the setup job calls this.
async fn setup_run(app: AppHandle) -> CommandResult<SyncReport> {
    let state = app.state::<AppState>();
    let settings = state.settings();
    let answerer = state.answerer();
    let started = Instant::now();
    setup_step(
        "ollama_install",
        setup::ensure_ollama_installed(setup_progress(&app)),
    )
    .await?;
    let child = setup_step(
        "ollama_start",
        setup::ensure_ollama_running(answerer.ollama()),
    )
    .await?;
    if let Some(child) = child {
        *state.ollama_child.lock().unwrap_or_else(|p| p.into_inner()) = Some(child);
    }
    // Also re-embeds the knowledge base when the embedding model changed.
    setup_step(
        "ollama_models",
        setup::ensure_ollama_models(&settings, setup_progress(&app)),
    )
    .await?;
    setup_step(
        "speech_model",
        setup::ensure_whisper_model(&settings, setup_progress(&app)),
    )
    .await?;
    let report = setup_step(
        "knowledge_base",
        ingest::sync_defaults(&answerer.kb, &answerer.profile, setup_progress(&app)),
    )
    .await?;
    finish_first_setup(&state, &settings).await;
    telemetry::event(
        "setup_finished",
        json!({
            "ms": started.elapsed().as_millis() as u64,
            "sources_added": report.added,
            "sources_updated": report.updated,
            "sources_failed": report.failed.len(),
        }),
    );
    Ok(report)
}

/// Runs one step of setup and reports how long it took and whether it
/// worked. A step that fails ends setup, so there is no `setup_finished`
/// after it.
async fn setup_step<T>(
    step: &'static str,
    work: impl Future<Output = anyhow::Result<T>>,
) -> CommandResult<T> {
    let started = Instant::now();
    let result = work.await;
    let ms = started.elapsed().as_millis() as u64;
    match &result {
        Ok(_) => telemetry::event(
            "setup_step",
            json!({ "step": step, "status": "ok", "ms": ms }),
        ),
        Err(err) => telemetry::event(
            "setup_step",
            json!({
                "step": step,
                "status": "failed",
                "ms": ms,
                "error_kind": posthog::error_kind(&format!("{err:#}")),
            }),
        ),
    }
    result.map_err(text)
}

/// Once, when setup first leaves everything ready: start with the game from
/// now on, so a new install needs nothing more from the player. Later runs
/// leave that choice as the player set it. Nothing here can fail setup.
async fn finish_first_setup(state: &AppState, settings: &Settings) {
    let Ok(marker) = spectre_core::paths::first_setup_marker() else {
        return;
    };
    if marker.exists() {
        return;
    }
    if !matches!(setup::status(settings).await, Ok(status) if status.ready()) {
        return;
    }
    if choose_autostart(state, true).is_ok() {
        let _ = std::fs::write(&marker, "");
    }
}

#[tauri::command]
pub async fn sync_sources(app: AppHandle, state: State<'_, AppState>) -> CommandResult<SyncReport> {
    let answerer = state.answerer();
    ingest::sync_defaults(&answerer.kb, &answerer.profile, progress(&app))
        .await
        .map_err(text)
}

#[tauri::command]
pub fn list_sources(state: State<'_, AppState>) -> CommandResult<Vec<SourceRow>> {
    state.answerer().kb.store.list_sources().map_err(text)
}

#[tauri::command]
pub fn kb_stats(state: State<'_, AppState>) -> CommandResult<Stats> {
    state.answerer().kb.store.stats().map_err(text)
}

#[derive(Serialize)]
pub struct Added {
    title: String,
    kind: String,
    #[serde(flatten)]
    outcome: Ingested,
}

/// Adds a web page, YouTube video or local file.
#[tauri::command]
pub async fn add_source(
    state: State<'_, AppState>,
    target: String,
    options: AddOptions,
) -> CommandResult<Added> {
    let answerer = state.answerer();
    let (document, outcome) = ingest::add(&answerer.kb, &answerer.profile, target.trim(), &options)
        .await
        .map_err(text)?;
    report_source_added(&document, &outcome);
    Ok(Added {
        title: document.title,
        kind: document.kind,
        outcome,
    })
}

/// Reports that a source was added: what kind of thing it is and how far
/// it is trusted. Not its address, file name or title, which are the
/// player's own business.
fn report_source_added(document: &Document, outcome: &Ingested) {
    let outcome = match outcome {
        Ingested::Added { .. } => "added",
        Ingested::Updated { .. } => "updated",
        Ingested::Unchanged => "unchanged",
        Ingested::Duplicate { .. } => "duplicate",
        Ingested::Empty => "empty",
    };
    telemetry::event(
        "source_added",
        json!({
            "kind": document.kind,
            "authority": document.authority,
            "outcome": outcome,
        }),
    );
}

#[tauri::command]
pub async fn add_note(
    state: State<'_, AppState>,
    note: String,
    options: AddOptions,
) -> CommandResult<Added> {
    let answerer = state.answerer();
    let (document, outcome) = ingest::add_note(&answerer.kb, &answerer.profile, &note, &options)
        .await
        .map_err(text)?;
    report_source_added(&document, &outcome);
    Ok(Added {
        title: document.title,
        kind: document.kind,
        outcome,
    })
}

#[tauri::command]
pub async fn update_source(state: State<'_, AppState>, id: i64) -> CommandResult<Ingested> {
    let answerer = state.answerer();
    let source = answerer
        .kb
        .store
        .source_by_id(id)
        .map_err(text)?
        .ok_or_else(|| format!("source {id} no longer exists"))?;
    ingest::update(&answerer.kb, &answerer.profile, &source)
        .await
        .map_err(text)
}

#[tauri::command]
pub fn remove_source(state: State<'_, AppState>, id: i64) -> CommandResult<()> {
    state
        .answerer()
        .kb
        .store
        .remove_source(id)
        .map(|_| ())
        .map_err(text)
}

#[tauri::command]
pub fn input_devices() -> CommandResult<Vec<String>> {
    audio::input_devices().map_err(text)
}

/// Answers a typed question. With the overlay running it appears there too.
#[tauri::command]
pub async fn ask(app: AppHandle, question: String) -> CommandResult<Answer> {
    voice::ask_text(&app, &question)
        .await
        .and_then(|answer| answer)
        .map_err(text)
}

fn watcher_exe() -> CommandResult<std::path::PathBuf> {
    let name = if cfg!(windows) {
        "spectre-watcher.exe"
    } else {
        "spectre-watcher"
    };
    let exe = std::env::current_exe()
        .map_err(|err| err.to_string())?
        .with_file_name(name);
    if exe.is_file() {
        Ok(exe)
    } else {
        Err(format!(
            "{} is missing; reinstall SPECTRE or build the watcher",
            exe.display()
        ))
    }
}

#[tauri::command]
pub fn autostart_enabled() -> CommandResult<bool> {
    autostart::registered()
        .map(|value| value.is_some())
        .map_err(text)
}

/// Turns "start with the game" on or off, and stores the choice in the
/// settings: the sign-in entry can be removed by an installer, and the
/// stored choice is what it is repaired from at the next start.
#[tauri::command]
pub fn set_autostart(state: State<'_, AppState>, enabled: bool) -> CommandResult<()> {
    choose_autostart(&state, enabled)
}

fn choose_autostart(state: &AppState, enabled: bool) -> CommandResult<()> {
    record_choice(
        enabled,
        || apply_autostart(enabled),
        || state.set_start_with_game(enabled).map_err(text),
    )
}

/// The order in which a choice about starting with the game takes effect.
/// `apply` changes the sign-in entry and the watcher; `keep` stores the
/// choice.
///
/// "On" is stored only once it is in force, so a watcher that is missing
/// does not leave a stored yes that every start then tries to repair. "Off"
/// is stored first: an entry that was removed while the stored choice still
/// said yes would be put back at the next start, against the player's wish.
fn record_choice(
    enabled: bool,
    apply: impl FnOnce() -> CommandResult<()>,
    keep: impl FnOnce() -> CommandResult<()>,
) -> CommandResult<()> {
    if enabled {
        apply()?;
        return keep();
    }
    keep()?;
    apply()
}

/// Turning it on also starts the watcher now; turning it off stops it.
fn apply_autostart(enabled: bool) -> CommandResult<()> {
    if enabled {
        let exe = watcher_exe()?;
        autostart::enable(&exe).map_err(text)?;
        // The watcher refuses to run twice, so this is safe if it is running.
        std::process::Command::new(&exe)
            .spawn()
            .map_err(|err| err.to_string())?;
    } else {
        autostart::disable().map_err(text)?;
        ProcessWatcher::new().kill_by_name("spectre-watcher.exe");
    }
    Ok(())
}

/// What the Privacy section of the settings window shows.
#[derive(Serialize)]
pub struct PrivacyInfo {
    /// The player's answer to the sharing question; `None` until asked.
    share_usage: Option<bool>,
    /// The random id this install is known by. Empty if it cannot be read.
    install_id: String,
    /// False in a build that was given no keys, which sends nothing
    /// whatever the answer.
    can_send: bool,
}

#[tauri::command]
pub fn privacy_info(state: State<'_, AppState>) -> PrivacyInfo {
    let status = telemetry::current_status();
    let install_id = match &status {
        Some(status) => status.install_id.clone(),
        None => telemetry::install::install_id().unwrap_or_default(),
    };
    PrivacyInfo {
        share_usage: state.settings().share_usage,
        install_id,
        can_send: status.is_some_and(|status| status.has_posthog || status.has_eval),
    }
}

/// Records the player's answer to the sharing question. It takes effect at
/// once: a "no" stops sending and discards whatever was waiting to go.
#[tauri::command]
pub fn set_sharing(state: State<'_, AppState>, share: bool) -> CommandResult<Settings> {
    let previous = state.settings().share_usage;
    let settings = state.set_sharing(share).map_err(text)?;
    if share && previous != Some(true) {
        // Only a "yes" can be reported: after a "no" nothing is sent, the
        // news of the "no" included.
        telemetry::event(
            "consent_changed",
            json!({ "share_usage": true, "was_asked_before": previous.is_some() }),
        );
    }
    Ok(settings)
}

/// Opens the privacy policy in the player's browser. The address is fixed
/// here, so the window cannot ask for anything else to be opened.
#[tauri::command]
pub fn open_privacy_policy() -> CommandResult<()> {
    let opener = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(telemetry::PRIVACY_URL)
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("could not open {}: {err}", telemetry::PRIVACY_URL))
}

/// The overlay calls this when the player brings the chat log up by hand.
#[tauri::command]
pub fn chat_log_opened() {
    telemetry::event("chat_log_opened", json!({}));
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn a_stale_settings_form_cannot_revert_the_autostart_choice() {
        // The form was loaded, then the player ticked "start with the game"
        // and answered the sharing question, then saved the form.
        let stored = Settings {
            start_with_game: Some(true),
            share_usage: Some(false),
            ..Settings::default()
        };
        let mut form = Settings {
            hotkey: "F8".into(),
            start_with_game: None,
            share_usage: None,
            ..Settings::default()
        };
        keep_own_choices(&mut form, &stored);
        assert_eq!(form.start_with_game, Some(true));
        assert_eq!(form.share_usage, Some(false));
        // What the form is for still goes through.
        assert_eq!(form.hotkey, "F8");

        let mut form = Settings {
            start_with_game: Some(true),
            ..Settings::default()
        };
        let stored = Settings {
            start_with_game: Some(false),
            ..Settings::default()
        };
        keep_own_choices(&mut form, &stored);
        assert_eq!(form.start_with_game, Some(false));
    }

    fn order_of(enabled: bool) -> Vec<&'static str> {
        let order = RefCell::new(Vec::new());
        record_choice(
            enabled,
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
        order.into_inner()
    }

    #[test]
    fn the_autostart_choice_is_stored_as_well_as_applied() {
        assert_eq!(order_of(true), ["apply", "keep"]);
        assert_eq!(order_of(false), ["keep", "apply"]);
    }

    #[test]
    fn turning_autostart_on_is_not_stored_when_it_could_not_be_done() {
        let is_kept = RefCell::new(false);
        let result = record_choice(
            true,
            || Err("spectre-watcher.exe is missing".into()),
            || {
                *is_kept.borrow_mut() = true;
                Ok(())
            },
        );
        assert!(result.is_err());
        assert!(!*is_kept.borrow());
    }

    #[test]
    fn turning_autostart_off_leaves_the_entry_when_it_could_not_be_stored() {
        let is_applied = RefCell::new(false);
        let result = record_choice(
            false,
            || {
                *is_applied.borrow_mut() = true;
                Ok(())
            },
            || Err("the settings file is read-only".into()),
        );
        assert!(result.is_err());
        assert!(!*is_applied.borrow());
    }
}
