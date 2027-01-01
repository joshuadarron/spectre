//! Starts the watcher at sign-in.
//!
//! Only the watcher is registered. It is the small always-on piece; the full
//! assistant is started by it and only while a game runs.

use std::path::{Path, PathBuf};

use anyhow::Result;

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const VALUE_NAME: &str = "SPECTRE Watcher";

#[cfg(windows)]
pub fn enable(watcher_exe: &Path) -> Result<()> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
    key.set_value(VALUE_NAME, &command_line(watcher_exe))?;
    Ok(())
}

#[cfg(windows)]
pub fn disable() -> Result<()> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
    match key.delete_value(VALUE_NAME) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

/// The registered watcher command line, if there is one.
#[cfg(windows)]
pub fn registered() -> Result<Option<String>> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
    match key.get_value::<String, _>(VALUE_NAME) {
        Ok(value) => Ok(Some(value)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

#[cfg(not(windows))]
pub fn enable(_watcher_exe: &Path) -> Result<()> {
    anyhow::bail!("start at sign-in is only implemented on Windows")
}

#[cfg(not(windows))]
pub fn disable() -> Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub fn registered() -> Result<Option<String>> {
    Ok(None)
}

/// What is stored as the sign-in entry for `watcher_exe`.
pub fn command_line(watcher_exe: &Path) -> String {
    format!("\"{}\"", watcher_exe.display())
}

/// The watcher that ships next to the program at `app_exe`.
pub fn watcher_beside(app_exe: &Path) -> PathBuf {
    app_exe.with_file_name(if cfg!(windows) {
        "spectre-watcher.exe"
    } else {
        "spectre-watcher"
    })
}

/// What has to be done at program start so that "start with the game" is
/// as the player chose it, whatever an installer did in between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repair {
    /// The choice to save in the settings, when it differs from the one
    /// that was passed in.
    pub remember: Option<bool>,
    /// Write the sign-in entry so that it names the current watcher.
    pub register: bool,
    /// Start the watcher. It refuses to run twice, so this is safe when
    /// one is already running.
    pub start_watcher: bool,
}

/// Decides the repair from the saved choice (`None`: never recorded), the
/// sign-in entry as it is now, and the watcher that belongs to this install.
///
/// A choice that was never recorded is taken from the sign-in entry when
/// there is one, which is how an install from before the setting existed
/// keeps what it had. With no entry it stays unrecorded: first setup or the
/// player decides. Nothing is ever removed here; turning it off is the
/// player's act alone.
pub fn plan(
    choice: Option<bool>,
    registered: Option<&str>,
    watcher_exe: &Path,
    watcher_exists: bool,
) -> Repair {
    let wanted = choice.unwrap_or(registered.is_some());
    let remember = (choice.is_none() && wanted).then_some(true);
    // An entry is never pointed at a watcher that is not there.
    let act = wanted && watcher_exists;
    let current = registered.is_some_and(|value| {
        value
            .trim()
            .eq_ignore_ascii_case(&command_line(watcher_exe))
    });
    Repair {
        remember,
        register: act && !current,
        start_watcher: act,
    }
}

/// Carries out [`plan`] against the real sign-in entry and returns the
/// choice to save, if it has to be saved.
pub fn reconcile(choice: Option<bool>, watcher_exe: &Path) -> Result<Option<bool>> {
    let registered = registered()?;
    let repair = plan(
        choice,
        registered.as_deref(),
        watcher_exe,
        watcher_exe.is_file(),
    );
    if repair.register {
        enable(watcher_exe)?;
    }
    if repair.start_watcher {
        std::process::Command::new(watcher_exe).spawn()?;
    }
    Ok(repair.remember)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WATCHER: &str = r"C:\Apps\SPECTRE\spectre-watcher.exe";

    fn decide(choice: Option<bool>, registered: Option<&str>) -> Repair {
        plan(choice, registered, Path::new(WATCHER), true)
    }

    fn here() -> String {
        command_line(Path::new(WATCHER))
    }

    #[test]
    fn autostart_is_restored_when_wanted_but_not_registered() {
        // What an uninstall followed by a reinstall leaves behind.
        let repair = decide(Some(true), None);
        assert!(repair.register);
        assert!(repair.start_watcher);
        assert_eq!(repair.remember, None);
    }

    #[test]
    fn an_entry_for_another_install_folder_is_pointed_at_this_watcher() {
        let elsewhere = r#""D:\Old\SPECTRE\spectre-watcher.exe""#;
        assert!(decide(Some(true), Some(elsewhere)).register);
    }

    #[test]
    fn a_correct_entry_is_left_alone_but_the_watcher_is_started() {
        // What an update leaves behind: the entry stands, the watcher was
        // stopped so its file could be replaced.
        let repair = decide(Some(true), Some(&here()));
        assert!(!repair.register);
        assert!(repair.start_watcher);
        assert!(!decide(Some(true), Some(&here().to_uppercase())).register);
    }

    #[test]
    fn an_unrecorded_choice_is_taken_from_the_entry() {
        let repair = decide(None, Some(&here()));
        assert_eq!(repair.remember, Some(true));
        assert!(!repair.register);
        assert!(repair.start_watcher);
    }

    #[test]
    fn an_unrecorded_choice_with_no_entry_stays_unrecorded() {
        let nothing = Repair {
            remember: None,
            register: false,
            start_watcher: false,
        };
        assert_eq!(decide(None, None), nothing);
    }

    #[test]
    fn a_player_who_turned_it_off_is_left_alone() {
        let nothing = Repair {
            remember: None,
            register: false,
            start_watcher: false,
        };
        assert_eq!(decide(Some(false), None), nothing);
        // Removing an entry is not this function's business either.
        assert_eq!(decide(Some(false), Some(&here())), nothing);
    }

    #[test]
    fn nothing_is_registered_for_a_watcher_that_is_missing() {
        let repair = plan(Some(true), None, Path::new(WATCHER), false);
        assert!(!repair.register);
        assert!(!repair.start_watcher);
    }
}
