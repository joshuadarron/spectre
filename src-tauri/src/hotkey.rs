//! Hotkey Manager: global shortcuts that work while the game has focus.

use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{anyhow, Result};
use spectre_core::settings::Settings;
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use crate::overlay::{self, Level, OverlayEvent};
use crate::state::AppState;
use crate::voice;

/// How often the focused window is checked.
const FOCUS_POLL: Duration = Duration::from_millis(250);

/// Registers the shortcuts in `settings`, replacing any registered before.
///
/// Fails if a shortcut is not valid or another program already holds it; the
/// message names which one.
pub fn register(app: &AppHandle, settings: &Settings) -> Result<()> {
    let shortcuts = app.global_shortcut();
    shortcuts
        .unregister_all()
        .map_err(|err| anyhow!("clearing shortcuts: {err}"))?;

    shortcuts
        .on_shortcut(settings.hotkey.as_str(), |app, _, event| {
            voice::on_hotkey(app, event.state() == ShortcutState::Pressed);
        })
        .map_err(|err| anyhow!("cannot use '{}' as the talk hotkey: {err}", settings.hotkey))?;

    if !settings.toggle_overlay_hotkey.is_empty() {
        shortcuts
            .on_shortcut(settings.toggle_overlay_hotkey.as_str(), |app, _, event| {
                if event.state() == ShortcutState::Pressed {
                    overlay::send(app, OverlayEvent::ToggleVisibility);
                }
            })
            .map_err(|err| {
                anyhow!(
                    "cannot use '{}' as the hide-overlay hotkey: {err}",
                    settings.toggle_overlay_hotkey
                )
            })?;
    }
    Ok(())
}

/// Executable name of the program whose window has keyboard focus.
#[cfg(windows)]
fn focused_program() -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };

    let mut path = [0u16; 1024];
    let mut length = path.len() as u32;
    // SAFETY: plain Win32 calls. `pid`, `path` and `length` outlive the
    // calls that write to them, and the process handle is closed before
    // returning.
    let found = unsafe {
        let window = GetForegroundWindow();
        if window.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, &mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let found = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length);
        CloseHandle(process);
        found != 0
    };
    if !found {
        return None;
    }
    let path = String::from_utf16_lossy(&path[..length as usize]);
    path.rsplit(['\\', '/']).next().map(str::to_string)
}

/// Whether one of `process_names` owns the focused window. Where that
/// cannot be asked, the game is assumed to have focus.
fn game_focused(process_names: &[String]) -> bool {
    #[cfg(windows)]
    {
        focused_program().is_some_and(|focused| {
            process_names
                .iter()
                .any(|name| focused.eq_ignore_ascii_case(name))
        })
    }
    #[cfg(not(windows))]
    {
        let _ = process_names;
        true
    }
}

/// Keeps the shortcuts registered only while the game's window has focus,
/// so the keys type normally everywhere else. Leaving the game in the
/// middle of a recording discards it.
pub fn follow_game_focus(app: AppHandle, process_names: Vec<String>) {
    app.state::<AppState>()
        .hotkeys_follow_focus
        .store(true, Ordering::Release);
    std::thread::spawn(move || {
        // The shortcuts are registered at startup, whatever has focus.
        let mut active = true;
        loop {
            let focused = game_focused(&process_names);
            if focused != active {
                active = focused;
                if focused {
                    let settings = app.state::<AppState>().settings();
                    if let Err(err) = register(&app, &settings) {
                        overlay::notice(&app, Level::Error, format!("{err:#}"));
                    }
                } else {
                    voice::cancel_recording(&app);
                    let _ = app.global_shortcut().unregister_all();
                }
            }
            std::thread::sleep(FOCUS_POLL);
        }
    });
}

/// After the shortcuts were registered from somewhere other than the focus
/// watch (saving settings): lets go of them again unless the game has focus.
pub fn release_unless_game_focused(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.hotkeys_follow_focus.load(Ordering::Acquire)
        && !game_focused(&state.profile.process_names)
    {
        let _ = app.global_shortcut().unregister_all();
    }
}
