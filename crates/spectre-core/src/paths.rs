//! Where SPECTRE keeps its files.

use std::path::PathBuf;

use anyhow::{Context, Result};

/// Root data folder (`%APPDATA%\spectre` on Windows). `SPECTRE_DATA_DIR`
/// overrides it, which keeps tests and experiments away from real data.
pub fn data_dir() -> Result<PathBuf> {
    let dir = match std::env::var_os("SPECTRE_DATA_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => dirs::data_dir()
            .context("no per-user data folder on this system")?
            .join("spectre"),
    };
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

fn subdir(name: &str) -> Result<PathBuf> {
    let dir = data_dir()?.join(name);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

pub fn settings_file() -> Result<PathBuf> {
    Ok(data_dir()?.join("settings.json"))
}

/// One SQLite knowledge base per game.
pub fn kb_file(game_id: &str) -> Result<PathBuf> {
    Ok(subdir("kb")?.join(format!("{game_id}.sqlite")))
}

/// What the player has got done so far, per game.
pub fn progress_file(game_id: &str) -> Result<PathBuf> {
    Ok(subdir("progress")?.join(format!("{game_id}.json")))
}

/// SPECTRE's own copy of Ollama, downloaded by setup when the computer has
/// none. Not created here: the folder appears only once a download is
/// complete.
pub fn ollama_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("ollama"))
}

/// Present once the first setup has finished, so that what is done for a
/// new install (starting with the game) is done only once.
pub fn first_setup_marker() -> Result<PathBuf> {
    Ok(data_dir()?.join("first-setup-done"))
}

/// A record of how each question was handled (see `trace`).
pub fn traces_dir() -> Result<PathBuf> {
    subdir("traces")
}

pub fn models_dir() -> Result<PathBuf> {
    subdir("models")
}

/// User-supplied game profiles, which override the built-in ones by id.
pub fn user_games_dir() -> Result<PathBuf> {
    subdir("games")
}
