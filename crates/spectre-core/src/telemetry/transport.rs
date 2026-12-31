//! The one place telemetry touches the network, behind a trait so the rest
//! can be tested without it.

use std::future::Future;
use std::time::Duration;

/// How long one request may take before it counts as unreachable.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// A POST to a sink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub url: String,
    /// Sent as `Authorization: Bearer <token>` when present.
    pub bearer: Option<String>,
    pub content_type: String,
    pub body: String,
}

/// What a sink said back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub body: String,
}

/// What became of something that was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The sink has it; it can be deleted.
    Delivered,
    /// The sink answered and would not take it. Sending the same thing
    /// again is unlikely to go better, so these are counted and capped.
    Refused(String),
    /// The sink could not be reached or is not working. Nothing is wrong
    /// with what was sent: it stays queued and is tried again later.
    Unreachable(String),
}

/// Sends requests. The app uses [`Http`]; tests use a stand-in.
pub trait Transport: Send + Sync {
    /// Posts `request`. `Err` means no reply was received at all.
    fn post(&self, request: Request) -> impl Future<Output = Result<Reply, String>> + Send;
}

/// The real network.
pub struct Http {
    client: reqwest::Client,
}

impl Http {
    /// A client with a timeout, so a stalled connection cannot hold up
    /// shutdown or the next attempt.
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .build()?,
        })
    }
}

impl Transport for Http {
    async fn post(&self, request: Request) -> Result<Reply, String> {
        let mut builder = self
            .client
            .post(&request.url)
            .header(reqwest::header::CONTENT_TYPE, &request.content_type)
            .body(request.body);
        if let Some(token) = &request.bearer {
            builder = builder.bearer_auth(token);
        }
        // The address is left out of the error: it is the same every time,
        // and for the evaluation sink it is not for printing.
        let response = builder
            .send()
            .await
            .map_err(|err| err.without_url().to_string())?;
        let status = response.status().as_u16();
        let body = response
            .text()
            .await
            .map_err(|err| err.without_url().to_string())?;
        Ok(Reply { status, body })
    }
}

/// Reads a status code the way both sinks mean it: success, a refusal of
/// this particular request, or trouble that has nothing to do with it (a
/// bad key, a rate limit, a server that is down).
pub fn outcome_of_status(status: u16) -> Outcome {
    match status {
        200..=299 => Outcome::Delivered,
        400 | 413 | 422 => Outcome::Refused(format!("HTTP {status}")),
        _ => Outcome::Unreachable(format!("HTTP {status}")),
    }
}
