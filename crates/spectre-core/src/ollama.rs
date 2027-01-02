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
    /// Why the model stopped, as Ollama gave it: "stop", or "length" when
    /// the reply was cut at the token limit. None when the stream ended
    /// without saying.
    pub done_reason: Option<String>,
}

/// How long a chat may send nothing, before its first byte or between two
/// pieces of the reply. Long enough for a cold model to load.
const CHAT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a whole chat reply may take, however steadily it arrives.
const CHAT_DEADLINE: Duration = Duration::from_secs(120);

/// A chat reply stalled or ran past its deadline. Its message is written
/// for the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatTimedOut;

impl std::fmt::Display for ChatTimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The model took too long to answer. Try asking again.")
    }
}

impl std::error::Error for ChatTimedOut {}

/// Longest reply to a question, in tokens: answers are a sentence or two.
const REPLY_TOKENS: u32 = 160;

#[derive(Clone)]
pub struct Ollama {
    base: String,
    http: reqwest::Client,
    chat_idle_timeout: Duration,
    chat_deadline: Duration,
}

impl Ollama {
    pub fn new(base_url: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        Ok(Self {
            base: base_url.trim_end_matches('/').to_string(),
            http,
            chat_idle_timeout: CHAT_IDLE_TIMEOUT,
            chat_deadline: CHAT_DEADLINE,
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
        // A download may sit on one layer for minutes: no idle limit here.
        read_ndjson(response, None, |line: Line| {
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
    ///
    /// Fails with [`ChatTimedOut`] when Ollama goes quiet for too long or the
    /// whole reply takes too long, so a hung model cannot hold the caller.
    pub async fn chat_stream(
        &self,
        model: &str,
        messages: &[ChatMessage],
        on_token: impl FnMut(&str),
    ) -> Result<ChatReply> {
        tokio::time::timeout(
            self.chat_deadline,
            self.chat_stream_unbounded(model, messages, REPLY_TOKENS, on_token),
        )
        .await
        .unwrap_or_else(|_| Err(ChatTimedOut.into()))
    }

    /// A longer piece of writing than an answer for the overlay: up to
    /// `max_tokens`, with no overall deadline, only the one on silence.
    /// For work nobody is waiting on mid-game, such as turning a transcript
    /// into notes.
    pub async fn write(
        &self,
        model: &str,
        messages: &[ChatMessage],
        max_tokens: u32,
    ) -> Result<ChatReply> {
        self.chat_stream_unbounded(model, messages, max_tokens, |_| {})
            .await
    }

    /// [`Self::chat_stream`] without the overall deadline.
    async fn chat_stream_unbounded(
        &self,
        model: &str,
        messages: &[ChatMessage],
        max_tokens: u32,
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
        let request = self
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
                "options": { "temperature": 0.2, "num_ctx": 8192, "num_predict": max_tokens },
                "keep_alive": "30m",
            }))
            .send();
        // Ollama answers with nothing at all, not even a status, until the
        // model is loaded and has its first word.
        let response = tokio::time::timeout(self.chat_idle_timeout, request)
            .await
            .map_err(|_| ChatTimedOut)?
            .map_err(|err| self.unreachable(err))?;
        let response = ok_or_ollama_error(response, model).await?;
        let mut answer = String::new();
        let mut stats = ChatStats::default();
        let mut done_reason = None;
        read_ndjson(response, Some(self.chat_idle_timeout), |line: Line| {
            if let Some(error) = line.error {
                bail!("Ollama: {error}");
            }
            if let Some(reason) = line.done_reason {
                done_reason = Some(reason.clone());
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
            done_reason,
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
/// With `idle`, fails with [`ChatTimedOut`] when nothing arrives for that long.
async fn read_ndjson<T: for<'de> Deserialize<'de>>(
    response: reqwest::Response,
    idle: Option<Duration>,
    mut handle: impl FnMut(T) -> Result<()>,
) -> Result<()> {
    let mut stream = response.bytes_stream();
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        let next = match idle {
            Some(idle) => tokio::time::timeout(idle, stream.next())
                .await
                .map_err(|_| ChatTimedOut)?,
            None => stream.next().await,
        };
        let Some(chunk) = next else { break };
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

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::time::Instant;

    use super::*;

    /// What the stand-in for Ollama does with a chat request.
    enum Stub {
        /// Accepts the request and never answers.
        Silent,
        /// Sends these lines, then keeps the connection open and says no more.
        ThenStalls(&'static [&'static str]),
        /// Sends these lines and ends the reply.
        ThenEnds(&'static [&'static str]),
        /// Sends the same line again and again, this far apart.
        Trickles(&'static str, Duration),
    }

    fn read_request(stream: &mut TcpStream) {
        let mut seen = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let Ok(read) = stream.read(&mut chunk) else {
                return;
            };
            if read == 0 {
                return;
            }
            seen.extend_from_slice(&chunk[..read]);
            let Some(head_end) = seen.windows(4).position(|bytes| bytes == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&seen[..head_end]).to_ascii_lowercase();
            let body_length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|length| length.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if seen.len() >= head_end + 4 + body_length {
                return;
            }
        }
    }

    fn send_line(stream: &mut TcpStream, line: &str) -> bool {
        let body = format!("{line}\n");
        stream
            .write_all(format!("{:x}\r\n{body}\r\n", body.len()).as_bytes())
            .and_then(|_| stream.flush())
            .is_ok()
    }

    /// Serves one chat request on a local port. The connection stays open
    /// until the returned sender is dropped.
    fn stub(behaviour: Stub) -> (Ollama, mpsc::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (hold, released) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            read_request(&mut stream);
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\n\
                        Transfer-Encoding: chunked\r\n\r\n";
            match behaviour {
                Stub::Silent => {}
                Stub::ThenStalls(lines) => {
                    let _ = stream.write_all(head.as_bytes());
                    lines.iter().all(|line| send_line(&mut stream, line));
                }
                Stub::ThenEnds(lines) => {
                    let _ = stream.write_all(head.as_bytes());
                    lines.iter().all(|line| send_line(&mut stream, line));
                    let _ = stream.write_all(b"0\r\n\r\n");
                    return;
                }
                Stub::Trickles(line, pause) => {
                    let _ = stream.write_all(head.as_bytes());
                    while send_line(&mut stream, line) {
                        if released.recv_timeout(pause) != Err(mpsc::RecvTimeoutError::Timeout) {
                            return;
                        }
                    }
                }
            }
            // Blocks until the test lets go of the sender.
            let _ = released.recv();
        });
        let ollama = Ollama::new(&format!("http://{address}")).unwrap();
        (ollama, hold)
    }

    fn timed_out(result: &Result<ChatReply>) -> bool {
        matches!(result, Err(err) if err.downcast_ref::<ChatTimedOut>().is_some())
    }

    const WORD: &str = r#"{"message":{"role":"assistant","content":"Salt "}}"#;

    #[tokio::test]
    async fn chat_stream_errors_when_the_stream_goes_idle() {
        let (mut ollama, _hold) = stub(Stub::ThenStalls(&[WORD]));
        ollama.chat_idle_timeout = Duration::from_millis(300);
        let mut shown = String::new();
        let started = Instant::now();
        let result = ollama
            .chat_stream("m", &[ChatMessage::user("hi")], |delta| {
                shown.push_str(delta)
            })
            .await;
        assert!(timed_out(&result), "{:?}", result.err());
        assert_eq!(shown, "Salt ");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn chat_stream_errors_when_no_reply_ever_starts() {
        let (mut ollama, _hold) = stub(Stub::Silent);
        ollama.chat_idle_timeout = Duration::from_millis(300);
        let started = Instant::now();
        let result = ollama
            .chat_stream("m", &[ChatMessage::user("hi")], |_| {})
            .await;
        assert!(timed_out(&result), "{:?}", result.err());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn chat_stream_errors_at_the_deadline_though_words_keep_coming() {
        let (mut ollama, _hold) = stub(Stub::Trickles(WORD, Duration::from_millis(40)));
        ollama.chat_idle_timeout = Duration::from_secs(5);
        ollama.chat_deadline = Duration::from_millis(400);
        let mut words = 0;
        let started = Instant::now();
        let result = ollama
            .chat_stream("m", &[ChatMessage::user("hi")], |_| words += 1)
            .await;
        assert!(timed_out(&result), "{:?}", result.err());
        assert!(words > 0);
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[tokio::test]
    async fn the_timeout_message_is_short_and_plain() {
        let (mut ollama, _hold) = stub(Stub::Silent);
        ollama.chat_idle_timeout = Duration::from_millis(100);
        let err = ollama
            .chat_stream("m", &[ChatMessage::user("hi")], |_| {})
            .await
            .err()
            .unwrap();
        assert_eq!(
            format!("{err:#}"),
            "The model took too long to answer. Try asking again."
        );
    }

    #[tokio::test]
    async fn chat_stream_reports_why_the_model_stopped() {
        let (ollama, _hold) = stub(Stub::ThenEnds(&[
            WORD,
            r#"{"message":{"role":"assistant","content":""},"done":true,"done_reason":"length","eval_count":160}"#,
        ]));
        let reply = ollama
            .chat_stream("m", &[ChatMessage::user("hi")], |_| {})
            .await
            .unwrap();
        assert_eq!(reply.text, "Salt ");
        assert_eq!(reply.done_reason.as_deref(), Some("length"));
        assert_eq!(reply.stats.stop_reason, "length");
        assert_eq!(reply.stats.reply_tokens, 160);

        let (ollama, _hold) = stub(Stub::ThenEnds(&[WORD]));
        let reply = ollama
            .chat_stream("m", &[ChatMessage::user("hi")], |_| {})
            .await
            .unwrap();
        assert_eq!(reply.done_reason, None);
    }
}
