//! Claude as the writer of notes: for sources whose text is too loose for a
//! small local model to get right (machine captions, long forum threads).
//!
//! Only this tool talks to Claude, and only when asked to with `--claude`.
//! The app never does.

use anthropic::types::beta::messages::{
    BetaEffortLevel, BetaFallbacksParam, BetaMessageParam, BetaOutputConfig, BetaStopReason,
    MessageCreateParams,
};
use anthropic::Client;
use anyhow::{bail, Context, Result};

/// The model used when none is named.
pub const DEFAULT_MODEL: &str = "claude-opus-5-6";
/// Characters of a source given to Claude at once. A whole video fits, so
/// advice is never split across two parts.
pub const PART_CHARS: usize = 300_000;
const MAX_TOKENS: i64 = 16_000;

/// A client that finds its credentials in the environment
/// (`ANTHROPIC_API_KEY`, or a profile from `ant auth login`).
pub fn client() -> Result<Client> {
    Client::from_env().context(
        "no Claude credentials found. Run `ant auth login`, or set ANTHROPIC_API_KEY, and try again",
    )
}

/// One request: the instructions, the material, and what Claude wrote.
pub async fn write(client: &Client, model: &str, system: String, user: String) -> Result<String> {
    let params = MessageCreateParams::new(model, [BetaMessageParam::user(user)], MAX_TOKENS)
        .system(system)
        // The default on this model is medium; said out loud so a change of
        // default does not change the notes.
        .output_config(BetaOutputConfig::new().effort(BetaEffortLevel::Medium))
        // A request the model declines is retried on another model by the
        // API itself, inside the same call.
        .add_beta("server-side-fallback-2026-07-01")
        .fallbacks(BetaFallbacksParam::Default);
    let message = client
        .beta()
        .messages()
        .create(params)
        .await
        .context("asking Claude")?;
    match message.stop_reason {
        Some(BetaStopReason::Refusal) => bail!("Claude declined this source"),
        Some(BetaStopReason::MaxTokens) => {
            bail!("Claude ran out of room before finishing, so nothing from this part was kept")
        }
        _ => Ok(message.text()),
    }
}
