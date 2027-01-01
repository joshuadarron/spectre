//! Empties the outbox into the sinks.

use anyhow::Result;

use super::config::Config;
use super::outbox::{Outbox, Sink};
use super::transport::{Outcome, Transport};
use super::{eval, posthog};

/// How often a sink may refuse an item before it is given up on.
pub const MAX_ATTEMPTS: u32 = 8;
/// Traces handed over in one pass. They are sent one a request, so this
/// keeps a long backlog from holding the pass for minutes.
const TRACES_PER_PASS: usize = 25;

/// How a pass went.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pass {
    /// Items delivered and deleted.
    pub delivered: usize,
    /// True when a sink could not be reached, so the next pass to that
    /// sink should wait.
    pub is_unreachable: bool,
}

impl Pass {
    /// This pass and `other` counted as one.
    pub fn and(self, other: Pass) -> Pass {
        Pass {
            delivered: self.delivered + other.delivered,
            is_unreachable: self.is_unreachable || other.is_unreachable,
        }
    }
}

/// The current time as the sinks want it: RFC 3339, UTC.
pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Sends what is queued for `sink`, oldest first, deleting what is
/// delivered. Each sink is drained on its own, so one that cannot be
/// reached costs the other nothing.
///
/// `may_send` is asked before every request, so that switching sharing off
/// stops a pass that is already under way.
pub async fn drain(
    outbox: &Outbox,
    config: &Config,
    transport: &impl Transport,
    sink: Sink,
    may_send: impl Fn() -> bool,
) -> Result<Pass> {
    let mut pass = Pass::default();
    match sink {
        Sink::PostHog => drain_posthog(outbox, config, transport, &may_send, &mut pass).await?,
        Sink::Eval => drain_eval(outbox, config, transport, &may_send, &mut pass).await?,
    }
    Ok(pass)
}

async fn drain_posthog(
    outbox: &Outbox,
    config: &Config,
    transport: &impl Transport,
    may_send: &impl Fn() -> bool,
    pass: &mut Pass,
) -> Result<()> {
    let Some(sink) = &config.posthog else {
        return Ok(());
    };
    // Steps past a refused batch, so one pass does not send it twice.
    let mut after = 0;
    loop {
        let items = outbox.oldest(Sink::PostHog, after, posthog::BATCH_SIZE)?;
        let Some(last) = items.last() else {
            return Ok(());
        };
        if !may_send() {
            return Ok(());
        }
        after = last.id;
        let ids: Vec<i64> = items.iter().map(|item| item.id).collect();
        let bodies: Vec<&str> = items.iter().map(|item| item.body.as_str()).collect();
        let result = transport.post(posthog::batch_request(sink, &bodies)).await;
        match posthog::outcome(result) {
            Outcome::Delivered => {
                outbox.delete(&ids)?;
                pass.delivered += ids.len();
            }
            Outcome::Refused(_) => outbox.refused(&ids, MAX_ATTEMPTS)?,
            Outcome::Unreachable(_) => {
                pass.is_unreachable = true;
                return Ok(());
            }
        }
    }
}

async fn drain_eval(
    outbox: &Outbox,
    config: &Config,
    transport: &impl Transport,
    may_send: &impl Fn() -> bool,
    pass: &mut Pass,
) -> Result<()> {
    let Some(sink) = &config.eval else {
        return Ok(());
    };
    for item in outbox.oldest(Sink::Eval, 0, TRACES_PER_PASS)? {
        if !may_send() {
            return Ok(());
        }
        let result = transport
            .post(eval::request(sink, &item.body, &now()))
            .await;
        match eval::outcome(result) {
            Outcome::Delivered => {
                outbox.delete(&[item.id])?;
                pass.delivered += 1;
            }
            // One bad trace must not hold up the ones behind it.
            Outcome::Refused(_) => outbox.refused(&[item.id], MAX_ATTEMPTS)?,
            Outcome::Unreachable(_) => {
                pass.is_unreachable = true;
                return Ok(());
            }
        }
    }
    Ok(())
}
