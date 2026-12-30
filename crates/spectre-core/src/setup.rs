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

/// Starts `ollama serve` when nothing answers at the configured address.
///
/// Returns the child process if this call started one, so the caller can
/// stop it again on exit. Ollama that was already running is left alone.
pub async fn ensure_ollama_running(ollama: &Ollama) -> Result<Option<Child>> {
    if ollama.installed_models().await.is_ok() {
        return Ok(None);
    }
    let mut command = std::process::Command::new("ollama");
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
    let child = command
        .spawn()
        .context("Ollama is not running and could not be started. Is it installed?")?;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if ollama.installed_models().await.is_ok() {
            return Ok(Some(child));
        }
    }
    bail!("started Ollama but it did not respond within 10 seconds")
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
