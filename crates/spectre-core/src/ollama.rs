//! Minimal Ollama HTTP client: embeddings, streaming chat, model management.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".into(),
            content: content.into(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".into(),
            content: content.into(),
        }
    }
}

/// What Ollama reports once a reply is complete.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatStats {
    /// Why the model stopped: "stop" when it finished by itself, "length"
    /// when it ran into the reply limit.
    pub stop_reason: String,
    pub prompt_tokens: u64,
    pub reply_tokens: u64,
    /// Time spent loading the model, when it was not already loaded.
    pub load_ms: u64,
    pub prompt_ms: u64,
    pub reply_ms: u64,
}

pub struct ChatReply {
    pub text: String,
    pub stats: ChatStats,
}

#[derive(Clone)]
pub struct Ollama {
    base: String,
    http: reqwest::Client,
}

impl Ollama {
    pub fn new(base_url: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        Ok(Self {
            base: base_url.trim_end_matches('/').to_string(),
            http,
        })
    }

    fn unreachable(&self, err: reqwest::Error) -> anyhow::Error {
        anyhow!(
            "cannot reach Ollama at {} ({err}). Is Ollama running?",
            self.base
        )
    }

    /// Names of the models Ollama has installed.
    pub async fn installed_models(&self) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Tags {
            models: Vec<Model>,
        }
        #[derive(Deserialize)]
        struct Model {
            name: String,
        }
        let tags: Tags = self
            .http
            .get(format!("{}/api/tags", self.base))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|err| self.unreachable(err))?
            .error_for_status()?
            .json()
            .await?;
        Ok(tags.models.into_iter().map(|model| model.name).collect())
    }

    /// True when `model` is installed. `name` and `name:latest` are the same.
    pub async fn has_model(&self, model: &str) -> Result<bool> {
        let wanted = with_default_tag(model);
        Ok(self
            .installed_models()
            .await?
            .iter()
            .any(|have| with_default_tag(have) == wanted))
    }

    /// Downloads a model, reporting `(status, completed_bytes, total_bytes)`.
    pub async fn pull(&self, model: &str, mut progress: impl FnMut(&str, u64, u64)) -> Result<()> {
        #[derive(Deserialize)]
        struct Line {
            #[serde(default)]
            status: String,
            #[serde(default)]
            completed: u64,
            #[serde(default)]
            total: u64,
            error: Option<String>,
        }
        let response = self
            .http
            .post(format!("{}/api/pull", self.base))
            .json(&json!({ "model": model, "stream": true }))
            .send()
            .await
            .map_err(|err| self.unreachable(err))?
            .error_for_status()?;
        read_ndjson(response, |line: Line| {
            if let Some(error) = line.error {
                bail!("pulling {model}: {error}");
            }
            progress(&line.status, line.completed, line.total);
            Ok(())
        })
        .await
    }

    /// Embeds a batch of texts. Vectors come back L2-normalised by Ollama.
    pub async fn embed(&self, model: &str, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        #[derive(Deserialize)]
        struct Response {
            embeddings: Vec<Vec<f32>>,
        }
        let response = self
            .http
            .post(format!("{}/api/embed", self.base))
            .json(&json!({ "model": model, "input": inputs, "truncate": true }))
            .timeout(Duration::from_secs(300))
            .send()
            .await
            .map_err(|err| self.unreachable(err))?;
        let response = ok_or_ollama_error(response, model).await?;
        let body: Response = response.json().await.context("decoding embeddings")?;
        if body.embeddings.len() != inputs.len() {
            bail!(
                "Ollama returned {} embeddings for {} inputs",
                body.embeddings.len(),
                inputs.len()
            );
        }
        Ok(body.embeddings)
    }

    /// Streams a chat completion, calling `on_token` for each piece of text,
    /// and returns the whole answer with Ollama's figures for it.
    pub async fn chat_stream(
        &self,
        model: &str,
        messages: &[ChatMessage],
        mut on_token: impl FnMut(&str),
    ) -> Result<ChatReply> {
        // Durations are in nanoseconds. All but `message` come on the last line.
        #[derive(Deserialize)]
        struct Line {
            message: Option<Message>,
            error: Option<String>,
            done_reason: Option<String>,
            prompt_eval_count: Option<u64>,
            eval_count: Option<u64>,
            load_duration: Option<u64>,
            prompt_eval_duration: Option<u64>,
            eval_duration: Option<u64>,
        }
        #[derive(Deserialize)]
        struct Message {
            #[serde(default)]
            content: String,
        }
        let response = self
            .http
            .post(format!("{}/api/chat", self.base))
            .json(&json!({
                "model": model,
                "messages": messages,
                "stream": true,
                // Models that can reason out loud first would spend seconds
                // doing so before the player sees a word.
                "think": false,
                // Low temperature: answers should restate sources, not improvise.
                "options": { "temperature": 0.2, "num_ctx": 8192, "num_predict": 400 },
                "keep_alive": "30m",
            }))
            .send()
            .await
            .map_err(|err| self.unreachable(err))?;
        let response = ok_or_ollama_error(response, model).await?;
        let mut answer = String::new();
        let mut stats = ChatStats::default();
        read_ndjson(response, |line: Line| {
            if let Some(error) = line.error {
                bail!("Ollama: {error}");
            }
            if let Some(reason) = line.done_reason {
                stats = ChatStats {
                    stop_reason: reason,
                    prompt_tokens: line.prompt_eval_count.unwrap_or(0),
                    reply_tokens: line.eval_count.unwrap_or(0),
                    load_ms: line.load_duration.unwrap_or(0) / 1_000_000,
                    prompt_ms: line.prompt_eval_duration.unwrap_or(0) / 1_000_000,
                    reply_ms: line.eval_duration.unwrap_or(0) / 1_000_000,
                };
            }
            if let Some(message) = line.message {
                if !message.content.is_empty() {
                    on_token(&message.content);
                    answer.push_str(&message.content);
                }
            }
            Ok(())
        })
        .await?;
        Ok(ChatReply {
            text: answer,
            stats,
        })
    }

    /// Asks Ollama to drop a model from memory, freeing VRAM for the game.
    pub async fn unload(&self, model: &str) -> Result<()> {
        self.http
            .post(format!("{}/api/generate", self.base))
            .json(&json!({ "model": model, "keep_alive": 0 }))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|err| self.unreachable(err))?
            .error_for_status()?;
        Ok(())
    }
}

fn with_default_tag(model: &str) -> String {
    if model.contains(':') {
        model.to_string()
    } else {
        format!("{model}:latest")
    }
}

/// Turns an HTTP error into Ollama's own message, which names the real
/// problem ("model not found, try pulling it first") where the status does not.
async fn ok_or_ollama_error(response: reqwest::Response, model: &str) -> Result<reqwest::Response> {
    if response.status().is_success() {
        return Ok(response);
    }
    #[derive(Deserialize)]
    struct ErrorBody {
        error: String,
    }
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<ErrorBody>(&text)
        .map(|body| body.error)
        .unwrap_or(text);
    bail!("Ollama rejected the request for model '{model}' ({status}): {detail}")
}

/// Reads a newline-delimited JSON stream, handing each decoded line to `handle`.
async fn read_ndjson<T: for<'de> Deserialize<'de>>(
    response: reqwest::Response,
    mut handle: impl FnMut(T) -> Result<()>,
) -> Result<()> {
    let mut stream = response.bytes_stream();
    let mut buffer: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        buffer.extend_from_slice(&chunk.context("reading Ollama stream")?);
        while let Some(end) = buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = buffer.drain(..=end).collect();
            let line = line.trim_ascii();
            if !line.is_empty() {
                handle(serde_json::from_slice(line).context("decoding Ollama stream line")?)?;
            }
        }
    }
    let rest = buffer.trim_ascii();
    if !rest.is_empty() {
        handle(serde_json::from_slice(rest).context("decoding Ollama stream line")?)?;
    }
    Ok(())
}
