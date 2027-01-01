//! SPECTRE: a local, voice-activated gaming assistant overlay.
//!
//! Started by `spectre-watcher` when a game launches. Arguments:
//!
//! - `--game <id>`       the game profile to assist with (default: from settings)
//! - `--settings`        open only the settings window; no overlay, hotkey or microphone
//! - `--no-game-check`   keep running without the game (for development)
//! - `--ask <question>`  answer a typed question in the overlay; when SPECTRE is
//!                       already running, the question is handed to it

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod commands;
mod hotkey;
mod lifecycle;
mod overlay;
mod state;
mod transcribe;
mod voice;

use anyhow::{Context, Result};
use serde_json::json;
use spectre_core::process::ProcessWatcher;
use spectre_core::settings::Settings;
use spectre_core::{autostart, game, setup, telemetry};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, RunEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

use overlay::Level;
use state::{AppState, Mode};

struct Launch {
    game: Option<String>,
    mode: Mode,
    game_check: bool,
    ask: Option<String>,
}

impl Launch {
    fn from_args(mut args: impl Iterator<Item = String>) -> Self {
        let mut launch = Launch {
            game: None,
            mode: Mode::Assistant,
            game_check: std::env::var_os("SPECTRE_NO_GAME_CHECK").is_none(),
            ask: None,
        };
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--game" => launch.game = args.next(),
                "--settings" => launch.mode = Mode::SettingsOnly,
                "--no-game-check" => launch.game_check = false,
                "--ask" => launch.ask = args.next(),
                _ => {}
            }
        }
        launch
    }
}

/// Whether a second launch should put the settings window in front.
///
/// It should whenever the first launch would have: when settings were asked
/// for, when there is no game to assist with, and when SPECTRE was started
/// by hand (the watcher always names the game), so that the Start menu
/// shortcut never does nothing visible.
fn second_launch_shows_settings(second: &Launch, assistant_running: bool) -> bool {
    second.mode == Mode::SettingsOnly
        || !assistant_running
        || (second.game.is_none() && second.ask.is_none())
}

/// Puts "start with the game" back the way the player chose it. An update
/// stops the watcher and an uninstall removes its sign-in entry; neither is
/// the player's choice, which is kept in the settings.
fn repair_autostart(settings: &mut Settings) {
    // A development build or a scratch data folder must not take over the
    // sign-in entry of the installed program.
    if cfg!(debug_assertions) || std::env::var_os("SPECTRE_DATA_DIR").is_some() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let watcher = autostart::watcher_beside(&exe);
    // Best effort: failing here must not keep SPECTRE from starting.
    if let Ok(Some(choice)) = autostart::reconcile(settings.start_with_game, &watcher) {
        settings.start_with_game = Some(choice);
        let _ = settings.save();
    }
}

fn build_tray(app: &AppHandle) -> Result<()> {
    let settings = MenuItem::with_id(app, "settings", "Settings", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit SPECTRE", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&settings, &quit])?;
    let mut tray = TrayIconBuilder::with_id("spectre")
        .tooltip("SPECTRE")
        .menu(&menu)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "settings" => {
                if let Err(err) = overlay::open_settings(app) {
                    overlay::notice(app, Level::Error, format!("{err:#}"));
                }
            }
            "quit" => app.exit(0),
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// Answers a typed question in the overlay, as if it had been spoken.
fn ask_in_overlay(app: &AppHandle, question: String) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // A failed answer is shown in its own bubble. Only a question that
        // could not be asked at all needs saying separately.
        if let Err(not_asked) = voice::ask_text(&app, &question).await {
            overlay::notice(&app, Level::Info, format!("{not_asked:#}"));
        }
    });
}

/// Gets Ollama and the models ready in the background, and tells the player
/// about anything that is missing instead of failing silently on first use.
fn warm_up(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let settings = state.settings();
        let answerer = state.answerer();

        match setup::ensure_ollama_running(answerer.ollama()).await {
            Ok(Some(child)) => {
                *state.ollama_child.lock().unwrap_or_else(|p| p.into_inner()) = Some(child);
            }
            Ok(None) => {}
            Err(err) => overlay::notice(&app, Level::Error, format!("{err:#}")),
        }
        match setup::status(&settings).await {
            Ok(status) if !status.ready() => overlay::notice(
                &app,
                Level::Error,
                "SPECTRE is not fully set up. Open Settings from the tray icon and run setup.",
            ),
            Ok(_) => {}
            Err(err) => overlay::notice(&app, Level::Error, format!("{err:#}")),
        }
        if !settings.preload_models {
            return;
        }
        let loader = app.clone();
        let _ = tokio::task::spawn_blocking(move || loader.state::<AppState>().transcriber()).await;
        // A throwaway search loads the embedding model; a throwaway chat
        // loads the language model.
        let _ = answerer.kb.search("warm up", 1, None).await;
        let _ = answerer
            .ollama()
            .chat_stream(
                &settings.chat_model,
                &[spectre_core::ollama::ChatMessage::user("ok")],
                |_| {},
            )
            .await;
    });
}

/// Starts the overlay, tray, hotkeys and game watch in this process.
///
/// Returns false, having started nothing, when the game check is on and the
/// game is not running: the assistant has no business running without it.
fn start_assistant(app: &AppHandle, game_check: bool) -> Result<bool> {
    let state = app.state::<AppState>();
    let process_names = state.profile.process_names.clone();
    if game_check && !ProcessWatcher::new().any_running(&process_names) {
        return Ok(false);
    }
    if !state.become_assistant() {
        return Ok(true);
    }
    let settings = state.settings();
    overlay::create(app, settings.overlay_scale)?;
    build_tray(app).context("creating the tray icon")?;
    if let Err(err) = hotkey::register(app, &settings) {
        overlay::notice(app, Level::Error, format!("{err:#}"));
    }
    if game_check {
        lifecycle::exit_with_game(app.clone(), process_names.clone());
        hotkey::follow_game_focus(app.clone(), process_names);
    }
    warm_up(app.clone());
    Ok(true)
}

fn setup_app(app: &AppHandle, launch: &Launch) -> Result<bool> {
    let mut settings = Settings::load()?;
    // Before the game from the command line is applied: this may save the
    // settings, and that game is for this run only.
    repair_autostart(&mut settings);
    if let Some(game) = &launch.game {
        settings.game = game.clone();
    }
    let profile = game::load_profile(&settings.game)?;
    // Set up before anything can report. It sends nothing until the player
    // has agreed to sharing, and nothing at all in a build without keys.
    telemetry::init(&settings);
    tauri::async_runtime::spawn(telemetry::run());
    let has_answered = settings.share_usage.is_some();
    app.manage(AppState::new(Mode::SettingsOnly, settings, profile)?);
    overlay::report_screen(app);

    let is_assistant = launch.mode == Mode::Assistant && start_assistant(app, launch.game_check)?;
    let mode = if is_assistant {
        "assistant"
    } else {
        "settings"
    };
    telemetry::event("app_started", json!({ "mode": mode }));
    if !is_assistant {
        // Asked for, or started by hand with no game open, as from the
        // Start menu after installing: show settings, where setup lives,
        // rather than vanishing without a word.
        overlay::open_settings(app)?;
        return Ok(true);
    }
    if !has_answered {
        // The sharing question is asked in the settings window, and it is
        // asked before anything else, so it has to be put in front of
        // someone who upgraded and only ever sees the overlay.
        overlay::open_settings(app)?;
    }
    if let Some(question) = launch.ask.clone() {
        ask_in_overlay(app, question);
    }
    Ok(true)
}

fn main() {
    let launch = Launch::from_args(std::env::args().skip(1));
    let app = tauri::Builder::default()
        // Must be the first plugin: a second launch hands its arguments to
        // the running instance and exits.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // `args` are the second launch's, program name first.
            let second = Launch::from_args(args.into_iter().skip(1));
            // This process may be showing only the settings window. A
            // second launch that asked for the assistant makes it become
            // one here instead of leaving the player with no overlay.
            let assistant_running = second.mode == Mode::Assistant
                && match start_assistant(app, second.game_check) {
                    Ok(running) => running,
                    Err(err) => {
                        app.dialog()
                            .message(format!("SPECTRE could not start the overlay.\n\n{err:#}"))
                            .kind(MessageDialogKind::Error)
                            .title("SPECTRE")
                            .show(|_| {});
                        return;
                    }
                };
            if second_launch_shows_settings(&second, assistant_running) {
                let _ = overlay::open_settings(app);
            }
            if !assistant_running {
                return;
            }
            if let Some(question) = second.ask {
                ask_in_overlay(app, question);
            }
        }))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            commands::overlay_config,
            commands::overlay_ready,
            commands::app_info,
            commands::get_settings,
            commands::save_settings,
            commands::setup_status,
            commands::run_setup,
            commands::sync_sources,
            commands::list_sources,
            commands::kb_stats,
            commands::add_source,
            commands::add_note,
            commands::update_source,
            commands::remove_source,
            commands::input_devices,
            commands::ask,
            commands::autostart_enabled,
            commands::set_autostart,
            commands::privacy_info,
            commands::set_sharing,
            commands::open_privacy_policy,
            commands::chat_log_opened,
        ])
        .setup(move |app| {
            match setup_app(app.handle(), &launch) {
                Ok(true) => {}
                Ok(false) => app.handle().exit(0),
                Err(err) => {
                    // There is no console to print to, so say it in a dialog.
                    app.dialog()
                        .message(format!("SPECTRE could not start.\n\n{err:#}"))
                        .kind(MessageDialogKind::Error)
                        .title("SPECTRE")
                        .blocking_show();
                    app.handle().exit(1);
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build the SPECTRE application");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            if app.try_state::<AppState>().is_some() {
                lifecycle::shutdown(app);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(args: &[&str]) -> Launch {
        Launch::from_args(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn a_second_launch_by_hand_shows_the_settings_window() {
        // From the Start menu, with no game open and with the assistant up.
        assert!(second_launch_shows_settings(&launch(&[]), false));
        assert!(second_launch_shows_settings(&launch(&[]), true));
        assert!(second_launch_shows_settings(
            &launch(&["--settings"]),
            false
        ));
        // The game went away before the watcher's launch arrived: as on a
        // first launch, settings rather than nothing.
        assert!(second_launch_shows_settings(
            &launch(&["--game", "phasmophobia"]),
            false
        ));
    }

    #[test]
    fn a_second_launch_for_the_game_or_a_question_leaves_settings_alone() {
        assert!(!second_launch_shows_settings(
            &launch(&["--game", "phasmophobia"]),
            true
        ));
        assert!(!second_launch_shows_settings(
            &launch(&["--ask", "what ghost is it"]),
            true
        ));
    }

    /// The installer cannot be run in a test, so this checks its script:
    /// the data folder's path must reach PowerShell through the
    /// environment, never pasted into the command, where an apostrophe in
    /// the user's name would end the quoted string.
    #[test]
    fn the_uninstall_hook_does_not_paste_the_profile_path_into_powershell() {
        let hooks = include_str!("../installer-hooks.nsh");
        let powershell: Vec<&str> = hooks
            .lines()
            .filter(|line| line.contains("powershell"))
            .collect();
        assert!(!powershell.is_empty());
        for line in powershell {
            assert!(line.contains("$$env:APPDATA"), "{line}");
            assert!(
                !line.replace("$$env:APPDATA", "").contains("$APPDATA"),
                "{line}"
            );
        }
    }
}
