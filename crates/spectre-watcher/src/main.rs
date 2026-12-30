//! The SPECTRE watcher.
//!
//! This is the only part of SPECTRE that runs when no game is open. It polls
//! the process list, starts the assistant when a known game appears and makes
//! sure the assistant is gone once the game is. It opens no window, never
//! touches the microphone and loads no models.
//!
//! `spectre-watcher --install` registers it to start at sign-in,
//! `--uninstall` removes that again.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use spectre_core::autostart;
use spectre_core::game::{self, GameProfile};
use spectre_core::process::{ProcessWatcher, RunningProcess};

/// How often the process list is checked.
const POLL: Duration = Duration::from_secs(2);
/// How long the assistant gets to exit on its own after the game closes
/// before the watcher ends it.
const GRACE: Duration = Duration::from_secs(8);

fn assistant_exe() -> Result<PathBuf> {
    let name = if cfg!(windows) {
        "spectre.exe"
    } else {
        "spectre"
    };
    let exe = std::env::current_exe()?.with_file_name(name);
    if !exe.is_file() {
        anyhow::bail!("{} not found next to the watcher", exe.display());
    }
    Ok(exe)
}

/// One play session: a game profile and the game process running it.
#[derive(Clone, PartialEq)]
struct Session {
    game: String,
    process: RunningProcess,
}

fn current_session(processes: &mut ProcessWatcher, profiles: &[GameProfile]) -> Option<Session> {
    profiles.iter().find_map(|profile| {
        let process = processes.find(&profile.process_names)?;
        Some(Session {
            game: profile.id.clone(),
            process,
        })
    })
}

fn watch() -> Result<()> {
    let profiles = game::all_profiles()?;
    let exe = assistant_exe()?;
    let mut processes = ProcessWatcher::new();
    // The assistant this watcher started, and the session it was started for.
    let mut assistant: Option<(Child, Session)> = None;
    // A session whose assistant has already exited (it crashed, or the user
    // chose Quit). It is not relaunched for that session; a new run of the
    // game is a new session and gets a fresh assistant.
    let mut finished: Option<Session> = None;
    let mut game_gone_since: Option<Instant> = None;

    loop {
        let session = current_session(&mut processes, &profiles);

        if let Some((child, started_for)) = &mut assistant {
            if child.try_wait()?.is_some() {
                finished = Some(started_for.clone());
                assistant = None;
            }
        }

        match (&session, &mut assistant) {
            (Some(session), None) => {
                game_gone_since = None;
                if finished.as_ref() != Some(session) {
                    let child = Command::new(&exe)
                        .args(["--game", &session.game])
                        .spawn()
                        .with_context(|| format!("starting {}", exe.display()))?;
                    assistant = Some((child, session.clone()));
                }
            }
            (Some(session), Some((_, serving))) => {
                game_gone_since = None;
                // The game was restarted faster than anyone noticed; the same
                // assistant now belongs to the new session.
                *serving = session.clone();
            }
            (None, Some((child, _))) => {
                // The assistant watches the game too and exits by itself;
                // this is the backstop that guarantees it.
                let since = *game_gone_since.get_or_insert_with(Instant::now);
                if since.elapsed() > GRACE {
                    let _ = child.kill();
                    let _ = child.wait();
                    assistant = None;
                }
            }
            (None, None) => {
                finished = None;
                game_gone_since = None;
            }
        }
        std::thread::sleep(POLL);
    }
}

fn main() -> Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("--install") => return autostart::enable(&std::env::current_exe()?),
        Some("--uninstall") => return autostart::disable(),
        Some(other) => {
            anyhow::bail!("unknown argument '{other}' (expected --install or --uninstall)")
        }
        None => {}
    }
    let instance = single_instance::SingleInstance::new("spectre-watcher")
        .context("checking for another watcher")?;
    if !instance.is_single() {
        return Ok(());
    }
    watch()
}
