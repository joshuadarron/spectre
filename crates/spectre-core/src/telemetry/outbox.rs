//! The outbox: everything to be sent is written here first, so nothing is
//! lost to a crash, a closed game or a dead connection. The sender takes
//! items from the front and deletes them once they have been delivered.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::{params, Connection};

/// Where a queued item is headed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sink {
    /// A product-analytics event.
    PostHog,
    /// One question's trace, for the evaluation system.
    Eval,
}

impl Sink {
    /// Every sink there is.
    pub const ALL: [Sink; 2] = [Sink::PostHog, Sink::Eval];

    fn name(self) -> &'static str {
        match self {
            Sink::PostHog => "posthog",
            Sink::Eval => "eval",
        }
    }

    /// Its place in anything kept once per sink.
    pub(super) fn index(self) -> usize {
        match self {
            Sink::PostHog => 0,
            Sink::Eval => 1,
        }
    }
}

/// How much may wait for one sink before its oldest items are dropped. A
/// computer that is never online must not fill its disk. Each sink has
/// this much to itself, so a sink that stops taking items cannot push the
/// other's out. The default gives each of the two sinks half of what the
/// whole outbox may hold: 20,000 items and 50 MB.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_items: u64,
    pub max_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_items: 10_000,
            max_bytes: 25 * 1024 * 1024,
        }
    }
}

/// One queued item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Its place in the queue: lower was queued earlier.
    pub id: i64,
    /// The JSON to send.
    pub body: String,
    /// How many times the sink has refused it.
    pub attempts: u32,
}

/// How many items wait for each sink.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Depth {
    pub posthog: u64,
    pub eval: u64,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS outbox (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    sink      TEXT NOT NULL,
    body      TEXT NOT NULL,
    bytes     INTEGER NOT NULL,
    attempts  INTEGER NOT NULL DEFAULT 0,
    queued_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS outbox_sink ON outbox(sink, id);
";

/// What waits for one sink.
#[derive(Debug, Clone, Copy, Default)]
struct Totals {
    items: u64,
    bytes: u64,
}

struct Inner {
    conn: Connection,
    /// Totals for each sink's part of the queue, kept here so adding an
    /// item does not mean counting the table: adding happens on the answer
    /// path.
    totals: [Totals; Sink::ALL.len()],
}

impl Inner {
    fn recount(&mut self) -> Result<()> {
        for sink in Sink::ALL {
            let (items, bytes): (u64, u64) = self.conn.query_row(
                "SELECT COUNT(*), COALESCE(SUM(bytes), 0) FROM outbox WHERE sink = ?1",
                [sink.name()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            self.totals[sink.index()] = Totals { items, bytes };
        }
        Ok(())
    }

    /// Drops the oldest items for `sink` until what waits for it is within
    /// the limits. The other sink's items are never touched.
    fn trim(&mut self, sink: Sink, limits: Limits) -> Result<()> {
        let items = self.totals[sink.index()].items;
        if items > limits.max_items {
            self.conn.execute(
                "DELETE FROM outbox WHERE id IN
                 (SELECT id FROM outbox WHERE sink = ?1 ORDER BY id LIMIT ?2)",
                params![sink.name(), items - limits.max_items],
            )?;
            self.recount()?;
        }
        let bytes = self.totals[sink.index()].bytes;
        if bytes <= limits.max_bytes {
            return Ok(());
        }
        let mut excess = bytes - limits.max_bytes;
        let mut last_dropped: Option<i64> = None;
        {
            let mut oldest_first = self
                .conn
                .prepare("SELECT id, bytes FROM outbox WHERE sink = ?1 ORDER BY id")?;
            let mut rows = oldest_first.query([sink.name()])?;
            while let Some(row) = rows.next()? {
                last_dropped = Some(row.get(0)?);
                let bytes: u64 = row.get(1)?;
                if bytes >= excess {
                    break;
                }
                excess -= bytes;
            }
        }
        if let Some(id) = last_dropped {
            self.conn.execute(
                "DELETE FROM outbox WHERE sink = ?1 AND id <= ?2",
                params![sink.name(), id],
            )?;
        }
        self.recount()
    }
}

/// A durable queue of items waiting to be sent, oldest first.
pub struct Outbox {
    inner: Mutex<Inner>,
    limits: Limits,
}

impl Outbox {
    /// Opens the queue in `path`, creating it when it is not there.
    pub fn open(path: &Path, limits: Limits) -> Result<Self> {
        let conn = Connection::open(path)
            .with_context(|| format!("opening the telemetry outbox {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // The app and `spectre-kb telemetry status` may have it open at
        // once; wait a moment for the other instead of failing.
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        Self::with(conn, limits)
    }

    /// A queue that lives only in memory, for tests.
    pub fn in_memory(limits: Limits) -> Result<Self> {
        Self::with(Connection::open_in_memory()?, limits)
    }

    fn with(conn: Connection, limits: Limits) -> Result<Self> {
        conn.execute_batch(SCHEMA)?;
        let mut inner = Inner {
            conn,
            totals: Default::default(),
        };
        inner.recount()?;
        Ok(Self {
            inner: Mutex::new(inner),
            limits,
        })
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A poisoned lock means another thread panicked mid-query; the
        // connection itself is still usable.
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Adds an item to the back of the queue, dropping the oldest items
    /// for the same sink if that takes them over the limits.
    pub fn push(&self, sink: Sink, body: &str) -> Result<()> {
        let mut inner = self.inner();
        let bytes = body.len() as u64;
        inner.conn.execute(
            "INSERT INTO outbox (sink, body, bytes, queued_at) VALUES (?1, ?2, ?3, ?4)",
            params![sink.name(), body, bytes, crate::kb::now()],
        )?;
        let totals = &mut inner.totals[sink.index()];
        totals.items += 1;
        totals.bytes += bytes;
        if totals.items > self.limits.max_items || totals.bytes > self.limits.max_bytes {
            inner.trim(sink, self.limits)?;
        }
        Ok(())
    }

    /// Up to `limit` of the oldest items for `sink` queued after the item
    /// `after`, oldest first. `after` lets one pass step over items the
    /// sink refused without being handed them again.
    pub fn oldest(&self, sink: Sink, after: i64, limit: usize) -> Result<Vec<Item>> {
        let inner = self.inner();
        let mut statement = inner.conn.prepare(
            "SELECT id, body, attempts FROM outbox WHERE sink = ?1 AND id > ?2 ORDER BY id LIMIT ?3",
        )?;
        let items = statement
            .query_map(params![sink.name(), after, limit as i64], |row| {
                Ok(Item {
                    id: row.get(0)?,
                    body: row.get(1)?,
                    attempts: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<Item>>>()?;
        Ok(items)
    }

    /// Removes items that were delivered.
    pub fn delete(&self, ids: &[i64]) -> Result<()> {
        let mut inner = self.inner();
        {
            let tx = inner.conn.transaction()?;
            for id in ids {
                tx.execute("DELETE FROM outbox WHERE id = ?1", [id])?;
            }
            tx.commit()?;
        }
        inner.recount()
    }

    /// Records that the sink refused these items. One refused `max_attempts`
    /// times is dropped: something about it will never be accepted, and it
    /// must not be retried for ever.
    pub fn refused(&self, ids: &[i64], max_attempts: u32) -> Result<()> {
        let mut inner = self.inner();
        {
            let tx = inner.conn.transaction()?;
            for id in ids {
                tx.execute(
                    "UPDATE outbox SET attempts = attempts + 1 WHERE id = ?1",
                    [id],
                )?;
                tx.execute(
                    "DELETE FROM outbox WHERE id = ?1 AND attempts >= ?2",
                    params![id, max_attempts],
                )?;
            }
            tx.commit()?;
        }
        inner.recount()
    }

    /// Throws away everything that has not been sent.
    pub fn clear(&self) -> Result<()> {
        let mut inner = self.inner();
        inner.conn.execute("DELETE FROM outbox", [])?;
        inner.recount()
    }

    /// How many items wait for each sink.
    pub fn depth(&self) -> Result<Depth> {
        let inner = self.inner();
        let count = |sink: Sink| -> rusqlite::Result<u64> {
            inner.conn.query_row(
                "SELECT COUNT(*) FROM outbox WHERE sink = ?1",
                [sink.name()],
                |row| row.get(0),
            )
        };
        Ok(Depth {
            posthog: count(Sink::PostHog)?,
            eval: count(Sink::Eval)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bodies(items: &[Item]) -> Vec<&str> {
        items.iter().map(|item| item.body.as_str()).collect()
    }

    #[test]
    fn hands_items_back_oldest_first_and_by_sink() {
        let outbox = Outbox::in_memory(Limits::default()).unwrap();
        outbox.push(Sink::PostHog, "one").unwrap();
        outbox.push(Sink::Eval, "trace").unwrap();
        outbox.push(Sink::PostHog, "two").unwrap();
        outbox.push(Sink::PostHog, "three").unwrap();

        let first = outbox.oldest(Sink::PostHog, 0, 2).unwrap();
        assert_eq!(bodies(&first), ["one", "two"]);
        let rest = outbox.oldest(Sink::PostHog, first[1].id, 2).unwrap();
        assert_eq!(bodies(&rest), ["three"]);
        assert_eq!(
            bodies(&outbox.oldest(Sink::Eval, 0, 10).unwrap()),
            ["trace"]
        );
        assert_eq!(
            outbox.depth().unwrap(),
            Depth {
                posthog: 3,
                eval: 1
            }
        );
    }

    #[test]
    fn delivered_items_are_deleted_and_the_rest_stay() {
        let outbox = Outbox::in_memory(Limits::default()).unwrap();
        for body in ["one", "two", "three"] {
            outbox.push(Sink::PostHog, body).unwrap();
        }
        let sent: Vec<i64> = outbox
            .oldest(Sink::PostHog, 0, 2)
            .unwrap()
            .iter()
            .map(|item| item.id)
            .collect();
        outbox.delete(&sent).unwrap();
        assert_eq!(
            bodies(&outbox.oldest(Sink::PostHog, 0, 10).unwrap()),
            ["three"]
        );
    }

    #[test]
    fn drops_the_oldest_items_past_the_item_limit() {
        let limits = Limits {
            max_items: 3,
            max_bytes: u64::MAX,
        };
        let outbox = Outbox::in_memory(limits).unwrap();
        for body in ["one", "two", "three", "four", "five"] {
            outbox.push(Sink::PostHog, body).unwrap();
        }
        assert_eq!(
            bodies(&outbox.oldest(Sink::PostHog, 0, 10).unwrap()),
            ["three", "four", "five"]
        );
    }

    #[test]
    fn drops_the_oldest_items_past_the_size_limit() {
        let limits = Limits {
            max_items: u64::MAX,
            max_bytes: 10,
        };
        let outbox = Outbox::in_memory(limits).unwrap();
        for body in ["aaaa", "bbbb", "cccc"] {
            outbox.push(Sink::Eval, body).unwrap();
        }
        assert_eq!(
            bodies(&outbox.oldest(Sink::Eval, 0, 10).unwrap()),
            ["bbbb", "cccc"]
        );
    }

    #[test]
    fn a_backlog_for_one_sink_never_drops_what_waits_for_the_other() {
        let by_count = Limits {
            max_items: 2,
            max_bytes: u64::MAX,
        };
        let by_size = Limits {
            max_items: u64::MAX,
            max_bytes: 10,
        };
        for limits in [by_count, by_size] {
            let outbox = Outbox::in_memory(limits).unwrap();
            outbox.push(Sink::PostHog, "event").unwrap();
            // Traces the evaluation system is not taking pile up.
            for body in ["aaaa", "bbbb", "cccc", "dddd"] {
                outbox.push(Sink::Eval, body).unwrap();
            }
            assert_eq!(
                bodies(&outbox.oldest(Sink::PostHog, 0, 10).unwrap()),
                ["event"]
            );
            assert_eq!(
                bodies(&outbox.oldest(Sink::Eval, 0, 10).unwrap()),
                ["cccc", "dddd"]
            );
        }
    }

    #[test]
    fn the_sinks_share_the_documented_total_between_them() {
        let each = Limits::default();
        let sinks = Sink::ALL.len() as u64;
        assert_eq!(each.max_items * sinks, 20_000);
        assert_eq!(each.max_bytes * sinks, 50 * 1024 * 1024);
    }

    #[test]
    fn a_refused_item_is_kept_until_it_has_been_refused_too_often() {
        let outbox = Outbox::in_memory(Limits::default()).unwrap();
        outbox.push(Sink::Eval, "poison").unwrap();
        let id = outbox.oldest(Sink::Eval, 0, 1).unwrap()[0].id;
        outbox.refused(&[id], 2).unwrap();
        assert_eq!(outbox.oldest(Sink::Eval, 0, 1).unwrap()[0].attempts, 1);
        outbox.refused(&[id], 2).unwrap();
        assert!(outbox.oldest(Sink::Eval, 0, 1).unwrap().is_empty());
    }

    #[test]
    fn clearing_leaves_nothing_queued() {
        let outbox = Outbox::in_memory(Limits::default()).unwrap();
        outbox.push(Sink::PostHog, "one").unwrap();
        outbox.push(Sink::Eval, "trace").unwrap();
        outbox.clear().unwrap();
        assert_eq!(outbox.depth().unwrap(), Depth::default());
    }
}
