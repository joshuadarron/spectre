//! The SPECTRE watcher.
//!
//! This is the only part of SPECTRE that runs when no game is open. It polls
//! the process list, starts the assistant when a known game appears and makes
//! sure the assistant is gone once the game is. It opens no window, never
//! touches the microphone and loads no models.
//!
//! It has no window and, in a release build, no console, so what goes wrong
//! is written to `watcher.log` in the data folder.
//!
//! `spectre-watcher --install` registers it to start at sign-in,
//! `--uninstall` removes that again.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use spectre_core::autostart;
use spectre_core::game::{self, GameProfile};
use spectre_core::paths;
use spectre_core::process::{ProcessWatcher, RunningProcess};

/// How often the process list is checked.
const POLL: Duration = Duration::from_secs(2);
/// How long the assistant gets to exit on its own after the game closes
/// before the watcher ends it.
const GRACE: Duration = Duration::from_secs(8);
/// How many times in a row starting the assistant may fail for one session
/// before the watcher stops trying for that session. A launch can fail for a
/// moment (the file is locked by an update or a virus scan); one that keeps
/// failing will not be fixed by trying every two seconds for hours.
const MAX_LAUNCH_ATTEMPTS: u32 = 5;
/// The log starts over once it is this large.
const MAX_LOG_BYTES: u64 = 256 * 1024;

/// Appends a line to the watcher's log. Best effort: a watcher that cannot
/// log still has to watch.
fn log(message: &str) {
    eprintln!("{message}");
    let Ok(dir) = paths::data_dir() else { return };
    let path = dir.join("watcher.log");
    let too_large = std::fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_LOG_BYTES);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(!too_large)
        .write(true)
        .truncate(too_large)
        .open(&path);
    if let Ok(mut file) = file {
        let _ = writeln!(file, "{} {message}", unix_seconds());
    }
}

/// Seconds since 1970: enough to order and date the lines without pulling a
/// date library into the watcher.
fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Counts failed launches of the assistant for the current session.
#[derive(Default)]
struct LaunchFailures(u32);

impl LaunchFailures {
    /// Notes one more failure and says whether to stop trying.
    fn give_up_after_another(&mut self) -> bool {
        self.0 += 1;
        self.0 >= MAX_LAUNCH_ATTEMPTS
    }

    fn reset(&mut self) {
        self.0 = 0;
    }
}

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
    // A profile that cannot be read is skipped, not fatal: the other games
    // still get their assistant.
    let loaded = game::load_profiles();
    for problem in &loaded.problems {
        log(&format!("skipped {problem}"));
    }
    let profiles = loaded.profiles;
    let exe = assistant_exe()?;
    let mut processes = ProcessWatcher::new();
    // The assistant this watcher started, and the session it was started for.
    let mut assistant: Option<(Child, Session)> = None;
    // A session whose assistant has already exited (it crashed, or the user
    // chose Quit). It is not relaunched for that session; a new run of the
    // game is a new session and gets a fresh assistant.
    let mut finished: Option<Session> = None;
    let mut game_gone_since: Option<Instant> = None;
    let mut launch_failures = LaunchFailures::default();
    // Whether the last check on the assistant failed, so that a check which
    // keeps failing is logged once and not every two seconds.
    let mut wait_failing = false;

    loop {
        let session = current_session(&mut processes, &profiles);

        if let Some((child, started_for)) = &mut assistant {
            match child.try_wait() {
                Ok(Some(_)) => {
                    finished = Some(started_for.clone());
                    assistant = None;
                    wait_failing = false;
                }
                Ok(None) => wait_failing = false,
                // Its state is unknown, so it is kept: it is asked again on
                // the next poll and still ended once the game is gone.
                Err(err) => {
                    if !wait_failing {
                        log(&format!("checking on the assistant failed: {err}"));
                    }
                    wait_failing = true;
                }
            }
        }

        match (&session, &mut assistant) {
            (Some(session), None) => {
                game_gone_since = None;
                if finished.as_ref() != Some(session) {
                    match Command::new(&exe).args(["--game", &session.game]).spawn() {
                        Ok(child) => {
                            launch_failures.reset();
                            assistant = Some((child, session.clone()));
                        }
                        // Tried again on the next poll, a bounded number of
                        // times; a new run of the game starts over.
                        Err(err) => {
                            log(&format!("starting {} failed: {err}", exe.display()));
                            if launch_failures.give_up_after_another() {
                                log(&format!(
                                    "giving up on the assistant for this run of {}",
                                    session.game
                                ));
                                launch_failures.reset();
                                finished = Some(session.clone());
                            }
                        }
                    }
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
                launch_failures.reset();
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
    watch().inspect_err(|err| log(&format!("the watcher stopped: {err:#}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_launch_is_retried_a_bounded_number_of_times() {
        let mut failures = LaunchFailures::default();
        for _ in 1..MAX_LAUNCH_ATTEMPTS {
            assert!(!failures.give_up_after_another());
        }
        assert!(failures.give_up_after_another());
    }

    #[test]
    fn a_launch_that_worked_starts_the_count_over() {
        let mut failures = LaunchFailures::default();
        for _ in 1..MAX_LAUNCH_ATTEMPTS {
            failures.give_up_after_another();
        }
        failures.reset();
        assert!(!failures.give_up_after_another());
    }
}
