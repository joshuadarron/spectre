//! Claude as the writer of notes: for sources whose text is too loose for a
//! small local model to get right (machine captions, long forum threads).
//!
//! Only this tool talks to Claude, and only when asked to with `--claude`.
//! The app never does.
//!
//! Every call goes through one [`Writer`]. It answers from the ledger when
//! the same call was answered before, refuses a call that would pass a
//! spending limit before anything is sent, never lets another model answer
//! in place of the one asked for, and writes every call down with what it
//! used.

// `main.rs` still calls the old `write`, so the `Writer` is not used outside
// the tests yet. The task that moves the call sites over removes this line.
#![allow(dead_code)]

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anthropic::types::beta::messages::{
    BetaEffortLevel, BetaMessage, BetaMessageParam, BetaOutputConfig, BetaStopReason,
    MessageCreateParams,
};
use anthropic::{CallError, Client};
use anyhow::{anyhow, Context, Result};
use spectre_core::ledger::{self, Call, CallKey, Ledger, Limits, Outcome};

/// The model used when none is named.
pub const DEFAULT_MODEL: &str = "claude-opus-5-6";
/// Characters of a source given to Claude at once. A whole video fits, so
/// advice is never split across two parts.
pub const PART_CHARS: usize = 300_000;
/// The most tokens Claude may write in one reply.
const MAX_TOKENS: i64 = 16_000;
/// How many more times a call that failed for a passing reason is sent.
const MAX_RETRIES: u32 = 2;
/// The wait before the first retry. It doubles for the second.
const BACKOFF: Duration = Duration::from_secs(2);
/// The longest wait before a retry, whatever the server asks for.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// A client that finds its credentials in the environment
/// (`ANTHROPIC_API_KEY`, or a profile from `ant auth login`).
pub fn client() -> Result<Client> {
    Client::from_env().context(
        "no Claude credentials found. Run `ant auth login`, or set ANTHROPIC_API_KEY, and try again",
    )
}

/// How a reply ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The model finished what it had to say.
    Finished,
    /// The model would not answer.
    Declined,
    /// The reply limit was reached before the model finished.
    OutOfRoom,
    /// Anything else, by the name the API gives it. The reply may be cut
    /// short, so it is not kept.
    Other(String),
}

/// What came back from one send, in the few terms the writer needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub text: String,
    /// The model that answered, as the reply itself names it.
    pub model: String,
    pub stop: Stop,
    /// Every token read, including those written to or read from a cache.
    pub tokens_in: u64,
    pub tokens_out: u64,
}

/// A send that did not produce a reply.
#[derive(Debug)]
pub struct Failure {
    /// Whether sending the same request again may work: the connection
    /// broke, the service was busy or had a fault, or it asked us to slow
    /// down.
    pub retryable: bool,
    /// How long the server asked us to wait, when it said.
    pub wait: Option<Duration>,
    pub error: anyhow::Error,
}

type Sending<'a> = Pin<Box<dyn Future<Output = Result<Reply, Failure>> + Send + 'a>>;

/// The one place a request leaves the computer. A trait so tests can stand
/// in for Claude.
pub trait Sender: Send + Sync {
    /// Sends the request once. It must not retry: the writer does, and
    /// counts it.
    fn send(&self, request: MessageCreateParams) -> Sending<'_>;
}

/// The real sender.
struct Sdk(Client);

impl Sender for Sdk {
    fn send(&self, request: MessageCreateParams) -> Sending<'_> {
        Box::pin(send(&self.0, request))
    }
}

/// One send with the SDK's own retries turned off, so none go uncounted.
async fn send(client: &Client, request: MessageCreateParams) -> Result<Reply, Failure> {
    match client
        .beta()
        .messages()
        .create(request)
        .max_retries(0)
        .await
    {
        Ok(message) => Ok(reply(&message)),
        Err(error) => Err(Failure {
            retryable: error.is_retryable(),
            wait: match &error {
                CallError::Api(api) => api.retry_after(),
                _ => None,
            },
            error: anyhow::Error::new(error).context("asking Claude"),
        }),
    }
}

fn reply(message: &BetaMessage) -> Reply {
    let tokens = |count: i64| u64::try_from(count).unwrap_or(0);
    let usage = &message.usage;
    Reply {
        text: message.text(),
        model: message.model.as_str().to_string(),
        stop: match &message.stop_reason {
            Some(BetaStopReason::EndTurn | BetaStopReason::StopSequence) => Stop::Finished,
            Some(BetaStopReason::Refusal) => Stop::Declined,
            Some(BetaStopReason::MaxTokens) => Stop::OutOfRoom,
            Some(other) => Stop::Other(other.as_str().to_string()),
            None => Stop::Other("no reason given".to_string()),
        },
        // The API counts tokens written to and read from its cache apart
        // from the rest of the input. All of them were sent and paid for.
        tokens_in: tokens(usage.input_tokens)
            + tokens(usage.cache_creation_input_tokens.unwrap_or(0))
            + tokens(usage.cache_read_input_tokens.unwrap_or(0)),
        tokens_out: tokens(usage.output_tokens),
    }
}

/// The request for one call. It names one model and asks for no other: a
/// request the model declines is not passed to a different model by the API.
fn request(model: &str, system: String, user: String) -> MessageCreateParams {
    MessageCreateParams::new(model, [BetaMessageParam::user(user)], MAX_TOKENS)
        .system(system)
        // The default on this model is medium; said out loud so a change of
        // default does not change the notes.
        .output_config(BetaOutputConfig::new().effort(BetaEffortLevel::Medium))
}

/// Whether the model that answered is the one asked for. The API may answer
/// to a short name with the same model's dated name
/// (`claude-x` as `claude-x-20270101`, a date of eight digits); anything else
/// is another model, and so is a name that only goes on with a version
/// number (`claude-x-5` answered by `claude-x-5-6`).
fn same_model(asked: &str, answered: &str) -> bool {
    answered == asked
        || answered
            .strip_prefix(asked)
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|date| date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()))
}

/// Says why a reply may not be used, and how that is written down. Only a
/// reply that passes is stored as answered, because an answered call is
/// handed back for good.
fn fault(asked: &str, reply: &Reply) -> Option<(Outcome, String)> {
    if !same_model(asked, &reply.model) {
        return Some((
            Outcome::Failed,
            format!(
                "{} answered in place of {asked}, so nothing from this reply was kept",
                reply.model
            ),
        ));
    }
    match &reply.stop {
        Stop::Declined => Some((
            Outcome::Declined,
            "Claude declined this source, so it was skipped".to_string(),
        )),
        Stop::OutOfRoom => Some((
            Outcome::Failed,
            "Claude ran out of room before finishing, so nothing from this part was kept"
                .to_string(),
        )),
        Stop::Other(reason) => Some((
            Outcome::Failed,
            format!("Claude stopped early ({reason}), so nothing from this reply was kept"),
        )),
        Stop::Finished if reply.text.trim().is_empty() => Some((
            Outcome::Failed,
            "Claude sent back an empty reply, so nothing was kept".to_string(),
        )),
        Stop::Finished => None,
    }
}

/// The only way a call reaches Claude from the pipeline.
pub struct Writer {
    sender: Box<dyn Sender>,
    model: String,
    ledger: Arc<Ledger>,
    run: String,
    limits: Limits,
    backoff: Duration,
    /// Held for the whole of a call. The ledger sets nothing aside when it
    /// lets a call through, so two calls at once could both fit under a
    /// limit that only one of them fits under.
    turn: tokio::sync::Mutex<()>,
}

impl Writer {
    pub fn new(
        client: Client,
        model: impl Into<String>,
        ledger: Arc<Ledger>,
        run: impl Into<String>,
        limits: Limits,
    ) -> Writer {
        Self::with_sender(Box::new(Sdk(client)), model, ledger, run, limits)
    }

    /// A writer that sends through `sender` instead of the SDK.
    pub fn with_sender(
        sender: Box<dyn Sender>,
        model: impl Into<String>,
        ledger: Arc<Ledger>,
        run: impl Into<String>,
        limits: Limits,
    ) -> Writer {
        Writer {
            sender,
            model: model.into(),
            ledger,
            run: run.into(),
            limits,
            backoff: BACKOFF,
            turn: tokio::sync::Mutex::new(()),
        }
    }

    /// One call: the instructions, the material, and what Claude wrote.
    ///
    /// `step` and `prompt_version` say which prompt this is, and `source` is
    /// the address of what the material came from. Calls are sent one at a
    /// time. Every call is written to the ledger before this returns,
    /// whether it was answered, answered from an earlier reply, stopped by a
    /// limit, declined or failed.
    pub async fn write(
        &self,
        step: &str,
        prompt_version: &str,
        source: &str,
        system: String,
        user: String,
    ) -> Result<String> {
        let _turn = self.turn.lock().await;
        let mut call = Call {
            key: CallKey {
                step: step.to_string(),
                model: self.model.clone(),
                prompt_version: prompt_version.to_string(),
                input_hash: ledger::hash(&[&system, &user]),
            },
            run: self.run.clone(),
            source: source.to_string(),
            model_answered: None,
            tokens_in: 0,
            tokens_out: 0,
            retries: 0,
            outcome: Outcome::Cached,
            reply: None,
        };
        if let Some(reply) = self.ledger.cached(&call.key)? {
            self.ledger.record(&call)?;
            return Ok(reply);
        }

        // What one send may cost at most: everything sent, plus a full reply.
        let estimate = ledger::estimate_tokens(system.len() + user.len()) + MAX_TOKENS as u64;
        if let Err(refused) = self.ledger.admit(&self.run, source, estimate, &self.limits) {
            return self.close(
                call,
                Outcome::Refused,
                refused.context("not sent to Claude"),
            );
        }

        let request = request(&self.model, system, user);
        loop {
            let failure = match self.sender.send(request.clone()).await {
                Ok(reply) => {
                    call.tokens_in += reply.tokens_in;
                    call.tokens_out += reply.tokens_out;
                    call.model_answered = Some(reply.model.clone());
                    if let Some((outcome, reason)) = fault(&self.model, &reply) {
                        return self.close(call, outcome, anyhow!("{reason} ({source})"));
                    }
                    call.outcome = Outcome::Ok;
                    call.reply = Some(reply.text.clone());
                    self.ledger.record(&call)?;
                    return Ok(reply.text);
                }
                Err(failure) => failure,
            };
            // A send that failed says nothing of what it used. Counting it
            // at the estimate means calls that keep failing still reach a
            // limit.
            call.tokens_in += estimate;
            if !failure.retryable || call.retries >= MAX_RETRIES {
                let tries = match call.retries + 1 {
                    1 => "1 try".to_string(),
                    tries => format!("{tries} tries"),
                };
                return self.close(
                    call,
                    Outcome::Failed,
                    failure
                        .error
                        .context(format!("Claude did not answer after {tries} ({source})")),
                );
            }
            // The failed sends are not in the ledger yet, so they are taken
            // off the limits by hand before the next one is let through.
            let used = call.tokens_in + call.tokens_out;
            let left = Limits {
                per_call: self.limits.per_call,
                per_source: self.limits.per_source.saturating_sub(used),
                per_run: self.limits.per_run.saturating_sub(used),
            };
            if let Err(refused) = self.ledger.admit(&self.run, source, estimate, &left) {
                return self.close(
                    call,
                    Outcome::Failed,
                    refused.context(format!(
                        "not sent to Claude again: the tries that failed are counted as \
                         {used} tokens, and those are already taken off the limits named here"
                    )),
                );
            }
            let wait = failure
                .wait
                .unwrap_or(self.backoff * 2u32.pow(call.retries))
                .min(LONGEST_WAIT);
            tokio::time::sleep(wait).await;
            call.retries += 1;
        }
    }

    /// Writes down a call that gave no usable reply and hands back why.
    fn close(&self, mut call: Call, outcome: Outcome, error: anyhow::Error) -> Result<String> {
        call.outcome = outcome;
        self.ledger.record(&call)?;
        Err(error)
    }
}

/// One request with no ledger behind it: nothing is stored, limited or
/// written down.
///
/// Going away. It is here only so `main.rs` builds until its call sites move
/// to [`Writer::write`]. Do not add callers.
pub async fn write(client: &Client, model: &str, system: String, user: String) -> Result<String> {
    let reply = send(client, request(model, system, user))
        .await
        .map_err(|failure| failure.error)?;
    match fault(model, &reply) {
        Some((_, reason)) => Err(anyhow!(reason)),
        None => Ok(reply.text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anthropic::Nullable;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    const MODEL: &str = "claude-test-1";
    const VIDEO: &str = "https://youtu.be/one";
    const SYSTEM: &str = "Take notes on the fenced text.";
    const USER: &str = "A Jinn is faster when it can see you from further than 3 m away.";

    /// Stands in for Claude: hands back what it was loaded with, in order,
    /// and keeps every request it was given.
    #[derive(Default)]
    struct Fake {
        replies: Mutex<VecDeque<Result<Reply, Failure>>>,
        seen: Mutex<Vec<MessageCreateParams>>,
    }

    impl Fake {
        fn with(replies: impl IntoIterator<Item = Result<Reply, Failure>>) -> Arc<Fake> {
            Arc::new(Fake {
                replies: Mutex::new(replies.into_iter().collect()),
                seen: Mutex::default(),
            })
        }

        fn sent(&self) -> usize {
            self.seen.lock().unwrap().len()
        }
    }

    impl Sender for Arc<Fake> {
        fn send(&self, request: MessageCreateParams) -> Sending<'_> {
            self.seen.lock().unwrap().push(request);
            let next = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("the writer sent more calls than the test expected");
            Box::pin(async move { next })
        }
    }

    fn answer(text: &str) -> Result<Reply, Failure> {
        Ok(Reply {
            text: text.to_string(),
            model: MODEL.to_string(),
            stop: Stop::Finished,
            tokens_in: 120,
            tokens_out: 30,
        })
    }

    fn failure(retryable: bool) -> Result<Reply, Failure> {
        Err(Failure {
            retryable,
            wait: None,
            error: anyhow!("the service is busy"),
        })
    }

    fn roomy() -> Limits {
        Limits {
            per_call: 1_000_000,
            per_source: 1_000_000,
            per_run: 1_000_000,
        }
    }

    fn writer(fake: &Arc<Fake>, ledger: &Arc<Ledger>, limits: Limits) -> Writer {
        let mut writer = Writer::with_sender(
            Box::new(Arc::clone(fake)),
            MODEL,
            Arc::clone(ledger),
            "run-1",
            limits,
        );
        writer.backoff = Duration::ZERO;
        writer
    }

    fn ledger() -> Arc<Ledger> {
        Arc::new(Ledger::in_memory().unwrap())
    }

    async fn ask(writer: &Writer) -> Result<String> {
        writer
            .write(
                "notes",
                "notes-1",
                VIDEO,
                SYSTEM.to_string(),
                USER.to_string(),
            )
            .await
    }

    /// What one send of the test call is estimated at.
    fn estimate() -> u64 {
        ledger::estimate_tokens(SYSTEM.len() + USER.len()) + 16_000
    }

    #[tokio::test]
    async fn a_second_identical_call_sends_nothing_and_is_recorded_as_cached() {
        let fake = Fake::with([answer("- A note.")]);
        let ledger = ledger();
        let writer = writer(&fake, &ledger, roomy());

        assert_eq!(ask(&writer).await.unwrap(), "- A note.");
        assert_eq!(ask(&writer).await.unwrap(), "- A note.");

        assert_eq!(fake.sent(), 1);
        let total = ledger.report(Some("run-1")).unwrap().total;
        assert_eq!(total.calls_sent, 1);
        assert_eq!(total.cached, 1);
        // The cached call cost nothing more.
        assert_eq!((total.tokens_in, total.tokens_out), (120, 30));
    }

    #[tokio::test]
    async fn a_change_to_the_step_the_prompt_or_the_text_is_a_new_call() {
        let fake = Fake::with([
            answer("one"),
            answer("two"),
            answer("three"),
            answer("four"),
        ]);
        let ledger = ledger();
        let writer = writer(&fake, &ledger, roomy());
        let call = |step: &'static str, version: &'static str, user: &'static str| {
            writer.write(step, version, VIDEO, SYSTEM.to_string(), user.to_string())
        };

        assert_eq!(call("notes", "notes-1", USER).await.unwrap(), "one");
        assert_eq!(call("check", "notes-1", USER).await.unwrap(), "two");
        assert_eq!(call("notes", "notes-2", USER).await.unwrap(), "three");
        assert_eq!(
            call("notes", "notes-1", "Other text.").await.unwrap(),
            "four"
        );
        assert_eq!(call("notes", "notes-1", USER).await.unwrap(), "one");
        assert_eq!(fake.sent(), 4);
    }

    #[tokio::test]
    async fn a_reply_stored_by_an_earlier_run_is_used_by_a_later_one() {
        let fake = Fake::with([answer("- A note.")]);
        let ledger = ledger();
        ask(&writer(&fake, &ledger, roomy())).await.unwrap();

        let mut later = writer(&fake, &ledger, roomy());
        later.run = "run-2".to_string();
        assert_eq!(ask(&later).await.unwrap(), "- A note.");
        assert_eq!(fake.sent(), 1);
        assert_eq!(ledger.report(Some("run-2")).unwrap().total.cached, 1);
    }

    #[tokio::test]
    async fn a_call_over_the_limit_for_one_call_is_refused_before_it_is_sent() {
        let fake = Fake::with([]);
        let ledger = ledger();
        let limits = Limits {
            per_call: estimate() - 1,
            ..roomy()
        };

        let refused = ask(&writer(&fake, &ledger, limits)).await.unwrap_err();
        let refused = format!("{refused:#}");
        assert!(refused.contains("not sent to Claude"), "{refused}");
        assert!(refused.contains("for one call"), "{refused}");
        assert_eq!(fake.sent(), 0);
        let total = ledger.report(Some("run-1")).unwrap().total;
        assert_eq!((total.refused, total.calls_sent), (1, 0));
    }

    #[tokio::test]
    async fn the_reply_limit_is_part_of_what_a_call_is_estimated_at() {
        let fake = Fake::with([answer("- A note.")]);
        let ledger = ledger();
        // Room for everything sent, and for all but one token of a full reply.
        let short = Limits {
            per_call: estimate() - 1,
            ..roomy()
        };
        assert!(short.per_call > ledger::estimate_tokens(SYSTEM.len() + USER.len()));
        assert!(ask(&writer(&fake, &ledger, short)).await.is_err());

        let enough = Limits {
            per_call: estimate(),
            ..roomy()
        };
        ask(&writer(&fake, &ledger, enough)).await.unwrap();
        assert_eq!(fake.sent(), 1);
    }

    #[tokio::test]
    async fn a_call_that_takes_the_source_over_its_limit_is_refused_before_it_is_sent() {
        let fake = Fake::with([answer("- A note.")]);
        let ledger = ledger();
        // The first call uses 150 tokens, which leaves too little for another.
        let limits = Limits {
            per_source: estimate() + 149,
            ..roomy()
        };
        let writer = writer(&fake, &ledger, limits);
        ask(&writer).await.unwrap();

        let refused = writer
            .write(
                "notes",
                "notes-1",
                VIDEO,
                SYSTEM.to_string(),
                USER.replace("Jinn", "Mare"),
            )
            .await
            .unwrap_err();
        let refused = format!("{refused:#}");
        assert!(refused.contains("for one source"), "{refused}");
        assert_eq!(fake.sent(), 1);
        assert_eq!(ledger.report(Some("run-1")).unwrap().total.refused, 1);
    }

    #[tokio::test]
    async fn a_call_that_takes_the_run_over_its_limit_is_refused_before_it_is_sent() {
        let fake = Fake::with([answer("- A note.")]);
        let ledger = ledger();
        let limits = Limits {
            per_run: estimate() + 149,
            ..roomy()
        };
        let writer = writer(&fake, &ledger, limits);
        ask(&writer).await.unwrap();

        let refused = writer
            .write(
                "notes",
                "notes-1",
                "https://example.com/two",
                SYSTEM.to_string(),
                // Other text of the same length: the same text would be
                // answered from the first call's reply, whatever the source.
                USER.replace("Jinn", "Mare"),
            )
            .await
            .unwrap_err();
        let refused = format!("{refused:#}");
        assert!(refused.contains("for one run"), "{refused}");
        assert_eq!(fake.sent(), 1);
        assert_eq!(ledger.report(Some("run-1")).unwrap().total.refused, 1);
    }

    #[tokio::test]
    async fn a_refused_call_is_tried_again_once_the_limit_allows_it() {
        let fake = Fake::with([answer("- A note.")]);
        let ledger = ledger();
        let tight = Limits {
            per_call: 1,
            ..roomy()
        };
        assert!(ask(&writer(&fake, &ledger, tight)).await.is_err());
        assert_eq!(
            ask(&writer(&fake, &ledger, roomy())).await.unwrap(),
            "- A note."
        );
        assert_eq!(fake.sent(), 1);
    }

    #[tokio::test]
    async fn a_failure_worth_retrying_is_retried_and_counted() {
        let fake = Fake::with([failure(true), failure(true), answer("- A note.")]);
        let ledger = ledger();

        assert_eq!(
            ask(&writer(&fake, &ledger, roomy())).await.unwrap(),
            "- A note."
        );

        assert_eq!(fake.sent(), 3);
        let total = ledger.report(Some("run-1")).unwrap().total;
        assert_eq!(total.calls_sent, 1);
        assert_eq!(total.retries, 2);
        assert_eq!(total.failed, 0);
        // Each try that failed is counted at the estimate, on top of what
        // the answer used.
        assert_eq!(total.tokens_in, 2 * estimate() + 120);
        assert_eq!(total.tokens_out, 30);
    }

    #[tokio::test]
    async fn a_call_is_sent_at_most_three_times() {
        let fake = Fake::with([failure(true), failure(true), failure(true)]);
        let ledger = ledger();

        let failed = ask(&writer(&fake, &ledger, roomy())).await.unwrap_err();
        let failed = format!("{failed:#}");
        assert!(failed.contains("after 3 tries"), "{failed}");
        assert!(failed.contains("the service is busy"), "{failed}");

        assert_eq!(fake.sent(), 3);
        let total = ledger.report(Some("run-1")).unwrap().total;
        assert_eq!((total.failed, total.retries), (1, 2));
        // No usage came back, so the estimate stands in for every try.
        assert_eq!(total.tokens_in, 3 * estimate());
    }

    #[tokio::test]
    async fn a_failure_not_worth_retrying_is_not_retried() {
        let fake = Fake::with([failure(false)]);
        let ledger = ledger();

        let failed = ask(&writer(&fake, &ledger, roomy())).await.unwrap_err();
        assert!(format!("{failed:#}").contains("after 1 try "), "{failed:#}");

        assert_eq!(fake.sent(), 1);
        let total = ledger.report(Some("run-1")).unwrap().total;
        assert_eq!((total.failed, total.retries), (1, 0));
        assert_eq!(total.tokens_in, estimate());
    }

    #[tokio::test]
    async fn a_failed_call_is_not_a_cache_hit_afterwards() {
        let fake = Fake::with([failure(false), answer("- A note.")]);
        let ledger = ledger();
        let writer = writer(&fake, &ledger, roomy());

        assert!(ask(&writer).await.is_err());
        assert_eq!(ask(&writer).await.unwrap(), "- A note.");
        assert_eq!(fake.sent(), 2);
    }

    #[tokio::test]
    async fn calls_that_keep_failing_reach_the_limit() {
        let fake = Fake::with([failure(false), failure(false)]);
        let ledger = ledger();
        // Room for two sends and not for a third.
        let limits = Limits {
            per_source: 2 * estimate(),
            ..roomy()
        };
        let writer = writer(&fake, &ledger, limits);

        assert!(ask(&writer).await.is_err());
        assert!(ask(&writer).await.is_err());
        let refused = ask(&writer).await.unwrap_err();
        assert!(
            format!("{refused:#}").contains("for one source"),
            "{refused:#}"
        );
        assert_eq!(fake.sent(), 2);
    }

    #[tokio::test]
    async fn a_retry_that_would_pass_a_limit_is_not_sent() {
        let fake = Fake::with([failure(true)]);
        let ledger = ledger();
        // Room for one send. The try that failed used it up.
        let limits = Limits {
            per_source: estimate(),
            ..roomy()
        };

        let stopped = ask(&writer(&fake, &ledger, limits)).await.unwrap_err();
        let stopped = format!("{stopped:#}");
        assert!(stopped.contains("not sent to Claude again"), "{stopped}");
        assert!(stopped.contains("for one source"), "{stopped}");

        assert_eq!(fake.sent(), 1);
        let total = ledger.report(Some("run-1")).unwrap().total;
        assert_eq!((total.failed, total.retries), (1, 0));
        assert_eq!(total.tokens_in, estimate());
    }

    #[tokio::test]
    async fn a_declined_reply_is_recorded_as_declined_and_is_not_a_cache_hit_afterwards() {
        let declined = Ok(Reply {
            text: "I can't help with that.".to_string(),
            model: MODEL.to_string(),
            stop: Stop::Declined,
            tokens_in: 90,
            tokens_out: 8,
        });
        let fake = Fake::with([declined, answer("- A note.")]);
        let ledger = ledger();
        let writer = writer(&fake, &ledger, roomy());

        let error = ask(&writer).await.unwrap_err().to_string();
        assert!(error.contains("declined this source"), "{error}");
        assert!(error.contains("skipped"), "{error}");
        let total = ledger.report(Some("run-1")).unwrap().total;
        assert_eq!((total.declined, total.calls_sent), (1, 1));
        assert_eq!((total.tokens_in, total.tokens_out), (90, 8));

        // Asked again, it goes to the model again.
        assert_eq!(ask(&writer).await.unwrap(), "- A note.");
        assert_eq!(fake.sent(), 2);
    }

    #[tokio::test]
    async fn a_reply_that_ran_out_of_room_is_an_error_and_is_not_kept() {
        let cut = Ok(Reply {
            text: "- Half a no".to_string(),
            model: MODEL.to_string(),
            stop: Stop::OutOfRoom,
            tokens_in: 120,
            tokens_out: 16_000,
        });
        let fake = Fake::with([cut, answer("- A note.")]);
        let ledger = ledger();
        let writer = writer(&fake, &ledger, roomy());

        let error = ask(&writer).await.unwrap_err().to_string();
        assert!(error.contains("ran out of room"), "{error}");
        let total = ledger.report(Some("run-1")).unwrap().total;
        assert_eq!((total.failed, total.tokens_out), (1, 16_000));
        assert_eq!(ask(&writer).await.unwrap(), "- A note.");
    }

    #[tokio::test]
    async fn an_empty_reply_or_one_that_stopped_early_is_not_kept() {
        let empty = Ok(Reply {
            text: " \n".to_string(),
            model: MODEL.to_string(),
            stop: Stop::Finished,
            tokens_in: 120,
            tokens_out: 1,
        });
        let paused = Ok(Reply {
            text: "- Half a no".to_string(),
            model: MODEL.to_string(),
            stop: Stop::Other("pause_turn".to_string()),
            tokens_in: 120,
            tokens_out: 5,
        });
        let fake = Fake::with([empty, paused, answer("- A note.")]);
        let ledger = ledger();
        let writer = writer(&fake, &ledger, roomy());

        let error = ask(&writer).await.unwrap_err().to_string();
        assert!(error.contains("empty reply"), "{error}");
        let error = ask(&writer).await.unwrap_err().to_string();
        assert!(error.contains("pause_turn"), "{error}");
        assert_eq!(ledger.report(Some("run-1")).unwrap().total.failed, 2);
        assert_eq!(ask(&writer).await.unwrap(), "- A note.");
        assert_eq!(fake.sent(), 3);
    }

    #[tokio::test]
    async fn a_reply_from_another_model_is_not_kept() {
        let other = Ok(Reply {
            text: "- A note from someone else.".to_string(),
            model: "claude-other-9".to_string(),
            stop: Stop::Finished,
            tokens_in: 120,
            tokens_out: 30,
        });
        let fake = Fake::with([other, answer("- A note.")]);
        let ledger = ledger();
        let writer = writer(&fake, &ledger, roomy());

        let error = ask(&writer).await.unwrap_err().to_string();
        assert!(error.contains("claude-other-9"), "{error}");
        assert!(error.contains(MODEL), "{error}");
        let total = ledger.report(Some("run-1")).unwrap().total;
        assert_eq!((total.failed, total.tokens_in), (1, 120));
        assert_eq!(ask(&writer).await.unwrap(), "- A note.");
        assert_eq!(fake.sent(), 2);
    }

    #[test]
    fn a_dated_name_of_the_model_asked_for_is_the_same_model() {
        assert!(same_model("claude-x-1", "claude-x-1"));
        assert!(same_model("claude-x-1", "claude-x-1-20270101"));
        assert!(!same_model("claude-x-1", "claude-x-10"));
        assert!(!same_model("claude-opus-5", "claude-opus-5-6"));
        assert!(!same_model("claude-x-1", "claude-x-1-2027010"));
        assert!(!same_model("claude-x-1", "claude-x-1-202701011"));
        assert!(!same_model("claude-x-1", "claude-x-1-"));
        assert!(!same_model("claude-x-1", "claude-x-1-mini"));
        assert!(!same_model("claude-x-1", "claude-x"));
        assert!(!same_model("claude-x-1", ""));
    }

    #[tokio::test]
    async fn tokens_and_the_answering_model_land_in_the_ledger() {
        let dir = std::env::temp_dir().join(format!(
            "spectre-claude-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pipeline.sqlite");
        let dated = format!("{MODEL}-20270101");
        {
            let fake = Fake::with([Ok(Reply {
                text: "- A note.".to_string(),
                model: dated.clone(),
                stop: Stop::Finished,
                tokens_in: 4_321,
                tokens_out: 765,
            })]);
            let ledger = Arc::new(Ledger::open(&path).unwrap());
            ask(&writer(&fake, &ledger, roomy())).await.unwrap();

            let report = ledger.report(Some("run-1")).unwrap();
            assert_eq!(report.by_source.len(), 1);
            assert_eq!(report.by_source[0].0, VIDEO);
            assert_eq!(report.total.tokens_in, 4_321);
            assert_eq!(report.total.tokens_out, 765);
        }

        // The ledger has no reader for single calls, so the row is read as
        // a later run would find it: by its key, from the file.
        let ledger = Ledger::open(&path).unwrap();
        let key = CallKey {
            step: "notes".to_string(),
            model: MODEL.to_string(),
            prompt_version: "notes-1".to_string(),
            input_hash: ledger::hash(&[SYSTEM, USER]),
        };
        assert_eq!(ledger.cached(&key).unwrap().as_deref(), Some("- A note."));
        drop(ledger);
        let stored = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            stored
                .windows(dated.len())
                .any(|window| window == dated.as_bytes()),
            "the model that answered is not in the ledger file"
        );
    }

    #[test]
    fn usage_from_the_api_counts_cached_tokens_as_tokens_in() {
        let message: BetaMessage = serde_json::from_value(serde_json::json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "model": "claude-test-1",
            "content": [{ "type": "text", "text": "- A note." }],
            "stop_reason": "end_turn",
            "stop_sequence": null,
            "usage": {
                "input_tokens": 100,
                "cache_creation_input_tokens": 20,
                "cache_read_input_tokens": 3,
                "output_tokens": 40
            }
        }))
        .unwrap();
        assert_eq!(
            reply(&message),
            Reply {
                text: "- A note.".to_string(),
                model: "claude-test-1".to_string(),
                stop: Stop::Finished,
                tokens_in: 123,
                tokens_out: 40,
            }
        );
    }

    #[tokio::test]
    async fn the_request_names_one_model_and_carries_no_fallback() {
        let fake = Fake::with([answer("- A note.")]);
        let ledger = ledger();
        ask(&writer(&fake, &ledger, roomy())).await.unwrap();

        let seen = fake.seen.lock().unwrap();
        let request = &seen[0];
        assert_eq!(request.model.as_str(), MODEL);
        assert_eq!(request.max_tokens, 16_000);
        assert!(matches!(request.fallbacks, Nullable::Unset));
        assert!(matches!(request.fallback_credit_token, Nullable::Unset));
        assert!(request.betas.is_none());
        // And nothing by that name anywhere in what goes over the wire.
        let body = serde_json::to_string(request).unwrap();
        assert!(!body.contains("fallback"), "{body}");
        assert!(body.contains("\"effort\":\"medium\""), "{body}");
    }
}
