//! A record of every call to a remote model, and of what was decided about
//! each note.
//!
//! Remote calls cost money and send text off the computer, so the pipeline
//! keeps its own books: a call that was already answered is not sent again,
//! a call that would pass a spending limit is refused before it is sent, and
//! every call is written down with what it used. Notes that a model or a
//! check dropped or held are written down too, with the reason, so nothing
//! disappears with the terminal output.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS calls (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    at             TEXT NOT NULL,
    run            TEXT NOT NULL,
    source         TEXT NOT NULL,
    step           TEXT NOT NULL,
    model          TEXT NOT NULL,
    prompt_version TEXT NOT NULL,
    input_hash     TEXT NOT NULL,
    model_answered TEXT,
    tokens_in      INTEGER NOT NULL,
    tokens_out     INTEGER NOT NULL,
    retries        INTEGER NOT NULL,
    outcome        TEXT NOT NULL,
    reply          TEXT
);
CREATE INDEX IF NOT EXISTS calls_key ON calls(step, model, prompt_version, input_hash);
CREATE INDEX IF NOT EXISTS calls_run ON calls(run, source);
CREATE TABLE IF NOT EXISTS decisions (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    at       TEXT NOT NULL,
    run      TEXT NOT NULL,
    source   TEXT NOT NULL,
    note     TEXT NOT NULL,
    topic    TEXT NOT NULL,
    stage    TEXT NOT NULL,
    state    TEXT NOT NULL,
    reason   TEXT NOT NULL,
    passages TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS decisions_source ON decisions(source);
";

/// The outcomes of calls that really went to the model, as stored. Only
/// these use up the limits.
const SENT: &str = "('ok', 'declined', 'failed')";

/// SHA-256 of the parts, as hex. Each part's length goes in before the part,
/// so moving text from one part to the next always changes the result.
pub fn hash(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A guess at how many tokens this many characters come to. Deliberately
/// high (one token per three characters, rounded up): a limit should stop a
/// call a little early, never a little late.
pub fn estimate_tokens(chars: usize) -> u64 {
    (chars as u64).div_ceil(3)
}

/// What makes two calls the same call. A reply stored under one key answers
/// any later call with the same key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallKey {
    pub step: String,
    pub model: String,
    pub prompt_version: String,
    pub input_hash: String,
}

/// How many tokens, in plus out, may be spent.
///
/// The defaults are placeholders for the owner to tune once real runs show
/// what a source costs. They are set high enough not to stop normal work and
/// low enough that a runaway loop is stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// On one call.
    pub per_call: u64,
    /// On one source within a run.
    pub per_source: u64,
    /// On a whole run.
    pub per_run: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            per_call: 120_000,
            per_source: 300_000,
            per_run: 2_000_000,
        }
    }
}

/// How a call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The model answered.
    Ok,
    /// The model was asked and would not answer.
    Declined,
    /// The call was sent and went wrong.
    Failed,
    /// A limit stopped the call before it was sent.
    Refused,
    /// An earlier reply was used; nothing was sent.
    Cached,
}

impl Outcome {
    fn name(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Declined => "declined",
            Outcome::Failed => "failed",
            Outcome::Refused => "refused",
            Outcome::Cached => "cached",
        }
    }
}

/// One call to a remote model, or one that was answered or stopped without
/// being sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub key: CallKey,
    pub run: String,
    pub source: String,
    /// The model that answered, which may not be the one asked for.
    pub model_answered: Option<String>,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub retries: u32,
    pub outcome: Outcome,
    /// Kept only when the outcome is [`Outcome::Ok`].
    pub reply: Option<String>,
}

/// What was decided about one note, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Decision {
    pub run: String,
    pub source: String,
    pub note: String,
    pub topic: String,
    /// "vet" or "check".
    pub stage: String,
    pub state: String,
    pub reason: String,
    /// What was read to reach the decision, as "Page - Section".
    pub passages: Vec<String>,
}

/// Counts for a set of calls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Row {
    /// Calls that went to the model, however they ended.
    pub calls_sent: u64,
    /// Calls answered from an earlier reply.
    pub cached: u64,
    /// Calls a limit stopped.
    pub refused: u64,
    /// Sent calls the model would not answer.
    pub declined: u64,
    /// Sent calls that went wrong.
    pub failed: u64,
    /// Tokens of the calls that were sent.
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub retries: u64,
}

impl Row {
    /// What these calls cost, given the price of a million tokens each way.
    pub fn cost(&self, input_per_million: f64, output_per_million: f64) -> f64 {
        (self.tokens_in as f64 * input_per_million + self.tokens_out as f64 * output_per_million)
            / 1_000_000.0
    }

    fn add(&mut self, outcome: &str, calls: u64, tokens_in: u64, tokens_out: u64, retries: u64) {
        self.retries += retries;
        match outcome {
            "cached" => self.cached += calls,
            "refused" => self.refused += calls,
            _ => {
                self.calls_sent += calls;
                self.tokens_in += tokens_in;
                self.tokens_out += tokens_out;
                match outcome {
                    "declined" => self.declined += calls,
                    "failed" => self.failed += calls,
                    _ => {}
                }
            }
        }
    }
}

/// What a run, or every run, spent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Report {
    pub total: Row,
    /// One row per source, in order of the source's address.
    pub by_source: Vec<(String, Row)>,
}

pub struct Ledger {
    conn: Mutex<Connection>,
}

impl Ledger {
    /// Opens the ledger in `path`, creating it when it is not there.
    pub fn open(path: &Path) -> Result<Ledger> {
        let conn = Connection::open(path)
            .with_context(|| format!("opening the pipeline ledger {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // A long run and a report may have it open at once; wait for the
        // other instead of failing.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Self::with(conn)
    }

    /// A ledger that lives only in memory, for tests.
    pub fn in_memory() -> Result<Ledger> {
        Self::with(Connection::open_in_memory()?)
    }

    fn with(conn: Connection) -> Result<Ledger> {
        conn.execute_batch(SCHEMA)?;
        Ok(Ledger {
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A poisoned lock means another thread panicked mid-query; the
        // connection itself is still usable.
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The reply of the most recent call with exactly this key that the
    /// model answered. A call that was declined, failed or refused is never
    /// a hit: it must be tried again.
    pub fn cached(&self, key: &CallKey) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT reply FROM calls
                 WHERE step = ?1 AND model = ?2 AND prompt_version = ?3 AND input_hash = ?4
                   AND outcome = 'ok' AND reply IS NOT NULL
                 ORDER BY id DESC LIMIT 1",
                params![key.step, key.model, key.prompt_version, key.input_hash],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Says whether a call estimated at `estimate` tokens may be sent. It
    /// may not when that alone is over the limit for one call, or when it
    /// would take this source or this run over its limit. Only calls that
    /// were really sent count as spent: a cached or refused call cost
    /// nothing. The caller records the refused call itself.
    pub fn admit(&self, run: &str, source: &str, estimate: u64, limits: &Limits) -> Result<()> {
        if estimate > limits.per_call {
            bail!(
                "this call is estimated at {estimate} tokens, over the limit of {} tokens for \
                 one call (source {source})",
                limits.per_call
            );
        }
        let conn = self.conn();
        let spent_on_source: u64 = conn.query_row(
            &format!(
                "SELECT COALESCE(SUM(tokens_in + tokens_out), 0) FROM calls
                 WHERE run = ?1 AND source = ?2 AND outcome IN {SENT}"
            ),
            [run, source],
            |row| row.get(0),
        )?;
        if spent_on_source.saturating_add(estimate) > limits.per_source {
            bail!(
                "this source has used {spent_on_source} tokens in this run and the next call is \
                 estimated at {estimate}, which would pass the limit of {} tokens for one \
                 source (source {source})",
                limits.per_source
            );
        }
        let spent_on_run: u64 = conn.query_row(
            &format!(
                "SELECT COALESCE(SUM(tokens_in + tokens_out), 0) FROM calls
                 WHERE run = ?1 AND outcome IN {SENT}"
            ),
            [run],
            |row| row.get(0),
        )?;
        if spent_on_run.saturating_add(estimate) > limits.per_run {
            bail!(
                "this run has used {spent_on_run} tokens and the next call is estimated at \
                 {estimate}, which would pass the limit of {} tokens for one run (stopped at \
                 source {source})",
                limits.per_run
            );
        }
        Ok(())
    }

    /// Writes a call down, with the time. The reply is kept only for a call
    /// the model answered, since only that may be used again.
    pub fn record(&self, call: &Call) -> Result<()> {
        let reply = match call.outcome {
            Outcome::Ok => call.reply.as_deref(),
            _ => None,
        };
        self.conn().execute(
            "INSERT INTO calls (at, run, source, step, model, prompt_version, input_hash,
                                model_answered, tokens_in, tokens_out, retries, outcome, reply)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                crate::kb::now(),
                call.run,
                call.source,
                call.key.step,
                call.key.model,
                call.key.prompt_version,
                call.key.input_hash,
                call.model_answered,
                call.tokens_in,
                call.tokens_out,
                call.retries,
                call.outcome.name(),
                reply,
            ],
        )?;
        Ok(())
    }

    /// Writes down what was decided about a note.
    pub fn decide(&self, decision: &Decision) -> Result<()> {
        self.conn().execute(
            "INSERT INTO decisions (at, run, source, note, topic, stage, state, reason, passages)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                crate::kb::now(),
                decision.run,
                decision.source,
                decision.note,
                decision.topic,
                decision.stage,
                decision.state,
                decision.reason,
                serde_json::to_string(&decision.passages)?,
            ],
        )?;
        Ok(())
    }

    /// The decisions about one source's notes, or about every note, newest
    /// first.
    pub fn decisions(&self, source: Option<&str>) -> Result<Vec<Decision>> {
        let conn = self.conn();
        let mut statement = conn.prepare(
            "SELECT run, source, note, topic, stage, state, reason, passages FROM decisions
             WHERE ?1 IS NULL OR source = ?1 ORDER BY id DESC",
        )?;
        let mut rows = statement.query([source])?;
        let mut decisions = Vec::new();
        while let Some(row) = rows.next()? {
            let passages: String = row.get(7)?;
            decisions.push(Decision {
                run: row.get(0)?,
                source: row.get(1)?,
                note: row.get(2)?,
                topic: row.get(3)?,
                stage: row.get(4)?,
                state: row.get(5)?,
                reason: row.get(6)?,
                passages: serde_json::from_str(&passages)
                    .context("reading the passages stored with a decision")?,
            });
        }
        Ok(decisions)
    }

    /// What one run spent, or every run when `run` is `None`: in total and
    /// source by source.
    pub fn report(&self, run: Option<&str>) -> Result<Report> {
        let conn = self.conn();
        let mut statement = conn.prepare(
            "SELECT source, outcome, COUNT(*), COALESCE(SUM(tokens_in), 0),
                    COALESCE(SUM(tokens_out), 0), COALESCE(SUM(retries), 0)
             FROM calls WHERE ?1 IS NULL OR run = ?1
             GROUP BY source, outcome ORDER BY source",
        )?;
        let mut rows = statement.query([run])?;
        let mut report = Report::default();
        while let Some(row) = rows.next()? {
            let source: String = row.get(0)?;
            let outcome: String = row.get(1)?;
            let (calls, tokens_in, tokens_out, retries): (u64, u64, u64, u64) =
                (row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?);
            report
                .total
                .add(&outcome, calls, tokens_in, tokens_out, retries);
            if report.by_source.last().map(|(last, _)| last) != Some(&source) {
                report.by_source.push((source, Row::default()));
            }
            if let Some((_, by_source)) = report.by_source.last_mut() {
                by_source.add(&outcome, calls, tokens_in, tokens_out, retries);
            }
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIDEO: &str = "https://youtu.be/one";
    const PAGE: &str = "https://example.com/two";

    fn key(input: &str) -> CallKey {
        CallKey {
            step: "notes".to_string(),
            model: "big-model".to_string(),
            prompt_version: "notes-1".to_string(),
            input_hash: hash(&[input]),
        }
    }

    fn call(run: &str, source: &str, outcome: Outcome, tokens_in: u64, tokens_out: u64) -> Call {
        Call {
            key: key(source),
            run: run.to_string(),
            source: source.to_string(),
            model_answered: Some("big-model".to_string()),
            tokens_in,
            tokens_out,
            retries: 0,
            outcome,
            reply: Some(format!("reply to {source}")),
        }
    }

    fn decision(source: &str, note: &str) -> Decision {
        Decision {
            run: "run-1".to_string(),
            source: source.to_string(),
            note: note.to_string(),
            topic: "ghosts".to_string(),
            stage: "check".to_string(),
            state: "contradicted".to_string(),
            reason: "the wiki says the opposite".to_string(),
            passages: vec!["Jinn - Behaviour".to_string(), "Jinn - Tips".to_string()],
        }
    }

    /// A folder of its own under the system's temporary folder, removed when
    /// the test ends.
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir =
                std::env::temp_dir().join(format!("spectre-ledger-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn moving_text_between_parts_changes_the_hash() {
        assert_ne!(hash(&["ab", "c"]), hash(&["a", "bc"]));
        assert_ne!(hash(&["abc"]), hash(&["abc", ""]));
        assert_eq!(hash(&["ab", "c"]), hash(&["ab", "c"]));
        let hex = hash(&["ab", "c"]);
        assert_eq!(hex.len(), 64);
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn the_token_estimate_rounds_up() {
        assert_eq!(estimate_tokens(0), 0);
        assert_eq!(estimate_tokens(1), 1);
        assert_eq!(estimate_tokens(3), 1);
        assert_eq!(estimate_tokens(4), 2);
        assert_eq!(estimate_tokens(300), 100);
    }

    #[test]
    fn the_default_limits_are_the_placeholders_in_the_brief() {
        let limits = Limits::default();
        assert_eq!(limits.per_call, 120_000);
        assert_eq!(limits.per_source, 300_000);
        assert_eq!(limits.per_run, 2_000_000);
    }

    #[test]
    fn an_answered_call_is_found_again_by_its_key() {
        let ledger = Ledger::in_memory().unwrap();
        assert_eq!(ledger.cached(&key(VIDEO)).unwrap(), None);
        ledger
            .record(&call("run-1", VIDEO, Outcome::Ok, 10, 5))
            .unwrap();
        assert_eq!(
            ledger.cached(&key(VIDEO)).unwrap().as_deref(),
            Some("reply to https://youtu.be/one")
        );
        // Any part of the key that differs is a different call.
        assert_eq!(ledger.cached(&key(PAGE)).unwrap(), None);
        for other in [
            CallKey {
                step: "check".to_string(),
                ..key(VIDEO)
            },
            CallKey {
                model: "small-model".to_string(),
                ..key(VIDEO)
            },
            CallKey {
                prompt_version: "notes-2".to_string(),
                ..key(VIDEO)
            },
        ] {
            assert_eq!(ledger.cached(&other).unwrap(), None);
        }
    }

    #[test]
    fn the_most_recent_answer_is_the_one_handed_back() {
        let ledger = Ledger::in_memory().unwrap();
        let mut first = call("run-1", VIDEO, Outcome::Ok, 10, 5);
        first.reply = Some("old".to_string());
        let mut second = call("run-2", VIDEO, Outcome::Ok, 10, 5);
        second.reply = Some("new".to_string());
        ledger.record(&first).unwrap();
        ledger.record(&second).unwrap();
        // A later failure does not hide the answer that is there.
        ledger
            .record(&call("run-3", VIDEO, Outcome::Failed, 10, 0))
            .unwrap();
        assert_eq!(ledger.cached(&key(VIDEO)).unwrap().as_deref(), Some("new"));
    }

    #[test]
    fn a_declined_failed_or_refused_call_is_never_a_cache_hit() {
        for outcome in [Outcome::Declined, Outcome::Failed, Outcome::Refused] {
            let ledger = Ledger::in_memory().unwrap();
            // The reply is set on purpose: it must not be kept.
            ledger
                .record(&call("run-1", VIDEO, outcome, 10, 5))
                .unwrap();
            assert_eq!(ledger.cached(&key(VIDEO)).unwrap(), None, "{outcome:?}");
        }
    }

    #[test]
    fn an_answered_call_with_no_reply_stored_is_not_a_cache_hit() {
        let ledger = Ledger::in_memory().unwrap();
        let mut empty = call("run-1", VIDEO, Outcome::Ok, 10, 5);
        empty.reply = None;
        ledger.record(&empty).unwrap();
        assert_eq!(ledger.cached(&key(VIDEO)).unwrap(), None);
    }

    #[test]
    fn a_call_over_the_limit_for_one_call_is_refused() {
        let ledger = Ledger::in_memory().unwrap();
        let limits = Limits {
            per_call: 100,
            per_source: 1_000,
            per_run: 10_000,
        };
        ledger.admit("run-1", VIDEO, 100, &limits).unwrap();
        let refused = ledger
            .admit("run-1", VIDEO, 101, &limits)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("for one call"), "{refused}");
        assert!(refused.contains("101"), "{refused}");
        assert!(refused.contains("100"), "{refused}");
        assert!(refused.contains(VIDEO), "{refused}");
    }

    #[test]
    fn a_call_that_takes_a_source_over_its_limit_is_refused() {
        let ledger = Ledger::in_memory().unwrap();
        let limits = Limits {
            per_call: 100,
            per_source: 150,
            per_run: 10_000,
        };
        ledger
            .record(&call("run-1", VIDEO, Outcome::Ok, 60, 40))
            .unwrap();
        ledger.admit("run-1", VIDEO, 50, &limits).unwrap();
        let refused = ledger
            .admit("run-1", VIDEO, 51, &limits)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("for one source"), "{refused}");
        assert!(refused.contains("100"), "{refused}");
        assert!(refused.contains("51"), "{refused}");
        assert!(refused.contains("150"), "{refused}");
        assert!(refused.contains(VIDEO), "{refused}");
        // Another source, and the same source in another run, start from nothing.
        ledger.admit("run-1", PAGE, 100, &limits).unwrap();
        ledger.admit("run-2", VIDEO, 100, &limits).unwrap();
    }

    #[test]
    fn a_call_that_takes_the_run_over_its_limit_is_refused() {
        let ledger = Ledger::in_memory().unwrap();
        let limits = Limits {
            per_call: 100,
            per_source: 150,
            per_run: 250,
        };
        ledger
            .record(&call("run-1", VIDEO, Outcome::Ok, 60, 40))
            .unwrap();
        ledger
            .record(&call("run-1", PAGE, Outcome::Failed, 90, 10))
            .unwrap();
        let third = "https://example.com/three";
        ledger.admit("run-1", third, 50, &limits).unwrap();
        let refused = ledger
            .admit("run-1", third, 51, &limits)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("for one run"), "{refused}");
        assert!(refused.contains("200"), "{refused}");
        assert!(refused.contains("51"), "{refused}");
        assert!(refused.contains("250"), "{refused}");
        assert!(refused.contains(third), "{refused}");
        // Another run has spent nothing.
        ledger.admit("run-2", third, 100, &limits).unwrap();
    }

    #[test]
    fn cached_and_refused_calls_do_not_count_towards_the_limits() {
        let ledger = Ledger::in_memory().unwrap();
        let limits = Limits {
            per_call: 100,
            per_source: 100,
            per_run: 100,
        };
        ledger
            .record(&call("run-1", VIDEO, Outcome::Cached, 500, 500))
            .unwrap();
        ledger
            .record(&call("run-1", VIDEO, Outcome::Refused, 500, 500))
            .unwrap();
        ledger.admit("run-1", VIDEO, 100, &limits).unwrap();

        // A call the model declined was still sent and paid for.
        ledger
            .record(&call("run-1", VIDEO, Outcome::Declined, 1, 0))
            .unwrap();
        assert!(ledger.admit("run-1", VIDEO, 100, &limits).is_err());
    }

    #[test]
    fn the_report_adds_up_calls_by_source_and_in_total() {
        let ledger = Ledger::in_memory().unwrap();
        let mut retried = call("run-1", VIDEO, Outcome::Ok, 1_000, 200);
        retried.retries = 2;
        ledger.record(&retried).unwrap();
        ledger
            .record(&call("run-1", VIDEO, Outcome::Declined, 300, 10))
            .unwrap();
        ledger
            .record(&call("run-1", VIDEO, Outcome::Cached, 0, 0))
            .unwrap();
        let mut failed = call("run-1", PAGE, Outcome::Failed, 400, 0);
        failed.retries = 3;
        ledger.record(&failed).unwrap();
        // Tokens written on a refused call were never spent.
        ledger
            .record(&call("run-1", PAGE, Outcome::Refused, 9_999, 9_999))
            .unwrap();
        ledger
            .record(&call("run-2", PAGE, Outcome::Ok, 50, 50))
            .unwrap();

        let video = Row {
            calls_sent: 2,
            cached: 1,
            declined: 1,
            tokens_in: 1_300,
            tokens_out: 210,
            retries: 2,
            ..Row::default()
        };
        let page = Row {
            calls_sent: 1,
            refused: 1,
            failed: 1,
            tokens_in: 400,
            retries: 3,
            ..Row::default()
        };
        let report = ledger.report(Some("run-1")).unwrap();
        assert_eq!(
            report.by_source,
            vec![(PAGE.to_string(), page), (VIDEO.to_string(), video)]
        );
        assert_eq!(
            report.total,
            Row {
                calls_sent: 3,
                cached: 1,
                refused: 1,
                declined: 1,
                failed: 1,
                tokens_in: 1_700,
                tokens_out: 210,
                retries: 5,
            }
        );

        // With no run named, every run is counted.
        let everything = ledger.report(None).unwrap();
        assert_eq!(everything.total.calls_sent, 4);
        assert_eq!(everything.total.tokens_in, 1_750);
        assert_eq!(everything.total.tokens_out, 260);
        assert_eq!(everything.by_source.len(), 2);

        assert_eq!(
            ledger.report(Some("no-such-run")).unwrap(),
            Report::default()
        );
    }

    #[test]
    fn the_cost_is_tokens_times_the_price_per_million() {
        let row = Row {
            tokens_in: 2_000_000,
            tokens_out: 500_000,
            ..Row::default()
        };
        assert!((row.cost(3.0, 15.0) - 13.5).abs() < 1e-9);
        assert_eq!(Row::default().cost(3.0, 15.0), 0.0);
    }

    #[test]
    fn decisions_come_back_as_stored_newest_first() {
        let ledger = Ledger::in_memory().unwrap();
        let first = decision(VIDEO, "A Jinn speeds up when it is 3 m from you.");
        let second = Decision {
            stage: "vet".to_string(),
            state: "held".to_string(),
            reason: "names a ghost the source never mentions".to_string(),
            passages: Vec::new(),
            ..decision(PAGE, "A \"Wraith\" can't be tracked, they say.")
        };
        let third = decision(VIDEO, "Salt slows a Wraith.");
        for each in [&first, &second, &third] {
            ledger.decide(each).unwrap();
        }

        assert_eq!(
            ledger.decisions(None).unwrap(),
            vec![third.clone(), second.clone(), first.clone()]
        );
        assert_eq!(ledger.decisions(Some(VIDEO)).unwrap(), vec![third, first]);
        assert_eq!(ledger.decisions(Some(PAGE)).unwrap(), vec![second]);
        assert!(ledger
            .decisions(Some("https://nowhere"))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_ledger_opened_again_still_holds_its_rows() {
        let dir = TempDir::new();
        let path = dir.0.join("pipeline.sqlite");
        {
            let ledger = Ledger::open(&path).unwrap();
            ledger
                .record(&call("run-1", VIDEO, Outcome::Ok, 10, 5))
                .unwrap();
            ledger.decide(&decision(VIDEO, "A note.")).unwrap();
        }

        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(
            ledger.cached(&key(VIDEO)).unwrap().as_deref(),
            Some("reply to https://youtu.be/one")
        );
        assert_eq!(
            ledger.decisions(None).unwrap(),
            vec![decision(VIDEO, "A note.")]
        );
        assert_eq!(ledger.report(Some("run-1")).unwrap().total.calls_sent, 1);
        let limits = Limits {
            per_call: 100,
            per_source: 20,
            per_run: 100,
        };
        assert!(ledger.admit("run-1", VIDEO, 6, &limits).is_err());
    }

    #[test]
    fn two_ledgers_on_one_file_see_each_other() {
        let dir = TempDir::new();
        let path = dir.0.join("pipeline.sqlite");
        let writer = Ledger::open(&path).unwrap();
        let reader = Ledger::open(&path).unwrap();
        writer
            .record(&call("run-1", VIDEO, Outcome::Ok, 10, 5))
            .unwrap();
        assert_eq!(reader.report(None).unwrap().total.tokens_in, 10);
    }
}
