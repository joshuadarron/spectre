//! First-run setup: is everything SPECTRE needs present, and fetching it if not.

use std::path::PathBuf;
use std::process::Child;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use serde::Serialize;
use tokio::io::AsyncWriteExt;

use crate::kb::store::Store;
use crate::ollama::Ollama;
use crate::paths;
use crate::settings::Settings;

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub ollama_reachable: bool,
    pub chat_model_ready: bool,
    pub embedding_model_ready: bool,
    pub whisper_model_ready: bool,
    pub kb_sources: i64,
    pub kb_chunks: i64,
}

impl Status {
    pub fn ready(&self) -> bool {
        self.ollama_reachable
            && self.chat_model_ready
            && self.embedding_model_ready
            && self.whisper_model_ready
            && self.kb_chunks > 0
    }
}

pub async fn status(settings: &Settings) -> Result<Status> {
    let ollama = Ollama::new(&settings.ollama_url)?;
    let installed = ollama.installed_models().await.ok();
    let has = |model: &str| {
        let wanted = if model.contains(':') {
            model.to_string()
        } else {
            format!("{model}:latest")
        };
        installed
            .as_ref()
            .is_some_and(|models| models.iter().any(|have| *have == wanted))
    };
    let stats = Store::open(&paths::kb_file(&settings.game)?)?.stats()?;
    Ok(Status {
        ollama_reachable: installed.is_some(),
        chat_model_ready: has(&settings.chat_model),
        embedding_model_ready: has(&settings.embedding_model),
        whisper_model_ready: settings.whisper_model_path()?.is_file(),
        kb_sources: stats.sources,
        kb_chunks: stats.chunks,
    })
}

/// The Ollama release SPECTRE downloads for itself when the computer has
/// none: the program and its graphics libraries, with no installer.
const OLLAMA_ARCHIVE: &str =
    "https://github.com/ollama/ollama/releases/download/v0.40.26/ollama-windows-amd64.zip";

fn ollama_file_name() -> &'static str {
    if cfg!(windows) {
        "ollama.exe"
    } else {
        "ollama"
    }
}

/// Where Ollama is on this computer, if it is anywhere: SPECTRE's own copy,
/// a normal installation, or anything on the PATH.
pub fn ollama_program() -> Option<PathBuf> {
    let name = ollama_file_name();
    let mut places = Vec::new();
    if let Ok(own) = paths::ollama_dir() {
        places.push(own.join(name));
    }
    if let Some(local) = dirs::data_local_dir() {
        places.push(local.join("Programs").join("Ollama").join(name));
    }
    if let Some(path) = std::env::var_os("PATH") {
        places.extend(std::env::split_paths(&path).map(|dir| dir.join(name)));
    }
    places.into_iter().find(|place| place.is_file())
}

/// Makes sure Ollama is on this computer, downloading SPECTRE's own copy
/// when it is not. Nothing is installed system-wide: the copy lives in
/// SPECTRE's data folder and is only run by SPECTRE.
pub async fn ensure_ollama_installed(mut progress: impl FnMut(&str) + Send) -> Result<PathBuf> {
    if let Some(program) = ollama_program() {
        return Ok(program);
    }
    if !cfg!(all(windows, target_arch = "x86_64")) {
        bail!("Ollama is not installed. Install it from https://ollama.com and run setup again.");
    }
    download_ollama(&mut progress).await
}

/// Downloads and unpacks SPECTRE's own copy of Ollama.
async fn download_ollama(progress: &mut (impl FnMut(&str) + Send)) -> Result<PathBuf> {
    let data = paths::data_dir()?;
    let archive = data.join("ollama-download.zip.part");
    let unpacking = data.join("ollama.partial");
    let home = paths::ollama_dir()?;

    let response = reqwest::Client::new()
        .get(OLLAMA_ARCHIVE)
        .send()
        .await?
        .error_for_status()
        .context("downloading Ollama")?;
    let total = response.content_length().unwrap_or(0);
    let mut file = tokio::fs::File::create(&archive).await?;
    let mut stream = response.bytes_stream();
    let mut received: u64 = 0;
    let mut last_percent = u64::MAX;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("downloading Ollama")?;
        file.write_all(&chunk).await?;
        received += chunk.len() as u64;
        let percent = if total > 0 { received * 100 / total } else { 0 };
        if percent != last_percent {
            last_percent = percent;
            progress(&format!(
                "Downloading Ollama: {percent}% of {:.1} GB",
                total as f64 / 1e9
            ));
        }
    }
    file.flush().await?;
    drop(file);

    progress("Unpacking Ollama");
    // Unpacked beside its final place and renamed when whole, so a copy
    // that was interrupted halfway is never mistaken for a working one.
    let (from, into, to) = (archive.clone(), unpacking.clone(), home.clone());
    tokio::task::spawn_blocking(move || -> Result<()> {
        if into.exists() {
            std::fs::remove_dir_all(&into)?;
        }
        std::fs::create_dir_all(&into)?;
        zip::ZipArchive::new(std::fs::File::open(&from)?)?.extract(&into)?;
        if to.exists() {
            std::fs::remove_dir_all(&to)?;
        }
        std::fs::rename(&into, &to)?;
        Ok(())
    })
    .await
    .context("unpacking Ollama")??;
    let _ = tokio::fs::remove_file(&archive).await;

    let program = home.join(ollama_file_name());
    if !program.is_file() {
        bail!("the Ollama download did not contain {}", program.display());
    }
    Ok(program)
}

/// Starts `ollama serve` when nothing answers at the configured address.
///
/// Returns the child process if this call started one, so the caller can
/// stop it again on exit. Ollama that was already running is left alone.
/// Ollama has to be on the computer already; setup sees to that with
/// [`ensure_ollama_installed`].
pub async fn ensure_ollama_running(ollama: &Ollama) -> Result<Option<Child>> {
    if ollama.installed_models().await.is_ok() {
        return Ok(None);
    }
    let program = ollama_program().context(
        "Ollama is not on this computer yet. Open SPECTRE settings and run setup, which downloads it.",
    )?;
    let mut command = std::process::Command::new(&program);
    command
        .arg("serve")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("starting {}", program.display()))?;
    // A copy that was only just unpacked can be slow to start the first
    // time, while Windows scans it.
    for _ in 0..240 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if ollama.installed_models().await.is_ok() {
            return Ok(Some(child));
        }
    }
    let _ = child.kill();
    bail!("started Ollama but it did not respond within a minute")
}

/// Pulls the chat and embedding models if Ollama does not have them.
pub async fn ensure_ollama_models(
    settings: &Settings,
    mut progress: impl FnMut(&str) + Send,
) -> Result<()> {
    let ollama = Ollama::new(&settings.ollama_url)?;
    for model in [&settings.embedding_model, &settings.chat_model] {
        if ollama.has_model(model).await? {
            continue;
        }
        let mut last_percent = u64::MAX;
        ollama
            .pull(model, |status, completed, total| {
                let percent = if total > 0 {
                    completed * 100 / total
                } else {
                    0
                };
                if percent != last_percent {
                    last_percent = percent;
                    progress(&format!("Downloading {model}: {status} {percent}%"));
                }
            })
            .await?;
    }
    Ok(())
}

/// Downloads the configured whisper.cpp model if it is not on disk yet.
pub async fn ensure_whisper_model(
    settings: &Settings,
    mut progress: impl FnMut(&str) + Send,
) -> Result<PathBuf> {
    download_whisper_model(
        &settings.whisper_model,
        settings.whisper_model_path()?,
        &mut progress,
    )
    .await
}

async fn download_whisper_model(
    name: &str,
    path: PathBuf,
    progress: &mut (impl FnMut(&str) + Send),
) -> Result<PathBuf> {
    if path.is_file() {
        return Ok(path);
    }
    let url = format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-{name}.bin");
    let response = reqwest::Client::new()
        .get(&url)
        .send()
        .await?
        .error_for_status()
        .with_context(|| format!("no whisper model named '{name}' at {url}"))?;
    let total = response.content_length().unwrap_or(0);
    // Written under a temporary name so an interrupted download is never
    // mistaken for a complete model.
    let partial = path.with_extension("bin.part");
    let mut file = tokio::fs::File::create(&partial).await?;
    let mut stream = response.bytes_stream();
    let mut received: u64 = 0;
    let mut last_percent = u64::MAX;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("downloading whisper model")?;
        file.write_all(&chunk).await?;
        received += chunk.len() as u64;
        let percent = if total > 0 { received * 100 / total } else { 0 };
        if percent != last_percent {
            last_percent = percent;
            progress(&format!("Downloading whisper model {name}: {percent}%"));
        }
    }
    file.flush().await?;
    drop(file);
    tokio::fs::rename(&partial, &path).await?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Downloads the real Ollama archive (about 1.8 GB) into the folder
    /// named by `SPECTRE_DATA_DIR` and runs what was unpacked.
    /// Run with `cargo test -p spectre-core -- --ignored downloads_ollama`.
    #[test]
    #[ignore = "downloads about 1.8 GB"]
    fn downloads_ollama_and_runs_it() {
        assert!(
            std::env::var_os("SPECTRE_DATA_DIR").is_some(),
            "set SPECTRE_DATA_DIR to a scratch folder first"
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let program = runtime
            .block_on(download_ollama(&mut |line: &str| println!("{line}")))
            .unwrap();
        let output = std::process::Command::new(&program)
            .arg("--version")
            .output()
            .unwrap();
        println!("{}", String::from_utf8_lossy(&output.stdout));
        assert!(output.status.success());
        assert!(!paths::data_dir().unwrap().join("ollama.partial").exists());
    }
}
