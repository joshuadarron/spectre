//! Starts the watcher at sign-in.
//!
//! Only the watcher is registered. It is the small always-on piece; the full
//! assistant is started by it and only while a game runs.

use std::path::Path;

use anyhow::Result;

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const VALUE_NAME: &str = "SPECTRE Watcher";

#[cfg(windows)]
pub fn enable(watcher_exe: &Path) -> Result<()> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
    key.set_value(VALUE_NAME, &format!("\"{}\"", watcher_exe.display()))?;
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
