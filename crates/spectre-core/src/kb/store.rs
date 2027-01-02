//! SQLite storage for sources, chunks, embeddings and extracted facts.
//!
//! The spec suggests Qdrant or ChromaDB. Both are separate server processes,
//! which sits badly with "lightweight" and "nothing left running after the
//! game exits". A game's knowledge base is a few thousand chunks, so an
//! exhaustive dot-product scan over vectors stored in SQLite takes
//! milliseconds and needs no extra process. Everything vector-specific is
//! behind [`Store::search`], so a server-backed index can replace it later.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::chunk::Chunk;
use super::{Document, Fact};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sources (
    id           INTEGER PRIMARY KEY,
    uri          TEXT NOT NULL UNIQUE,
    kind         TEXT NOT NULL,
    title        TEXT NOT NULL,
    authority    TEXT NOT NULL,
    category     TEXT,
    game_version TEXT,
    published_at TEXT,
    retrieved_at TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    origin       TEXT,
    revision     TEXT,
    body_hash    TEXT
);
CREATE INDEX IF NOT EXISTS sources_hash ON sources(content_hash);
CREATE INDEX IF NOT EXISTS sources_origin ON sources(origin);
CREATE TABLE IF NOT EXISTS chunks (
    id        INTEGER PRIMARY KEY,
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    seq       INTEGER NOT NULL,
    section   TEXT NOT NULL,
    text      TEXT NOT NULL,
    embedding BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS chunks_source ON chunks(source_id);
CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(title, section, text, tokenize = 'porter unicode61');
CREATE TABLE IF NOT EXISTS facts (
    id        INTEGER PRIMARY KEY,
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    kind      TEXT NOT NULL,
    subject   TEXT NOT NULL,
    value     TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS skipped (
    uri      TEXT PRIMARY KEY,
    origin   TEXT,
    revision TEXT NOT NULL,
    outcome  TEXT NOT NULL,
    twin     TEXT,
    twin_hash TEXT
);
CREATE TABLE IF NOT EXISTS listed_entities (
    origin    TEXT NOT NULL,
    kind      TEXT NOT NULL,
    subject   TEXT NOT NULL,
    listed_at TEXT NOT NULL,
    PRIMARY KEY (origin, kind, subject)
);
";

/// Brings a database made by an earlier version up to [`SCHEMA`], then adds
/// what depends on the newer columns.
fn prepare(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    let has_body_hash = conn
        .prepare("SELECT 1 FROM pragma_table_info('sources') WHERE name = 'body_hash'")?
        .exists([])?;
    if !has_body_hash {
        conn.execute_batch("ALTER TABLE sources ADD COLUMN body_hash TEXT")?;
    }
    conn.execute_batch("CREATE INDEX IF NOT EXISTS sources_body ON sources(body_hash)")?;
    Ok(())
}

/// A page that was read at `revision` and not stored, so the next sync need
/// not read it again until it is edited.
#[derive(Debug, Clone, PartialEq)]
pub struct Skipped {
    pub revision: String,
    /// "empty" or "duplicate".
    pub outcome: String,
    /// For a duplicate, the address of the source holding the same content.
    pub twin: Option<String>,
    /// The twin's content hash when the page was skipped. Once the twin is
    /// edited the two may no longer say the same thing.
    pub twin_hash: Option<String>,
}

/// The entities a collection listed at its last sync, set against the ones
/// the knowledge base holds facts for.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct EntityCompleteness {
    /// Every entity the collection's entity category listed at the last
    /// sync. Empty when no listing has ever been recorded.
    pub listed: Vec<String>,
    /// Every entity with at least one stored fact of the kind asked about.
    pub stored: Vec<String>,
    /// Listed entities whose page is stored but yielded no fact.
    pub without_facts: Vec<String>,
    /// Listed entities whose page is not stored at all.
    pub not_imported: Vec<String>,
    /// When the listing was recorded.
    pub listed_at: Option<String>,
}

impl EntityCompleteness {
    /// Listed entities with no stored fact, for either reason.
    pub fn missing(&self) -> Vec<String> {
        self.listed
            .iter()
            .filter(|entity| !self.stored.contains(entity))
            .cloned()
            .collect()
    }

    /// True only when a listing was recorded and every listed entity has
    /// facts. An unknown listing is not a complete one.
    pub fn is_complete(&self) -> bool {
        !self.listed.is_empty() && self.missing().is_empty()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceRow {
    pub id: i64,
    pub uri: String,
    pub kind: String,
    pub title: String,
    pub authority: String,
    pub category: Option<String>,
    pub game_version: Option<String>,
    pub published_at: Option<String>,
    pub retrieved_at: String,
    pub content_hash: String,
    pub origin: Option<String>,
    pub revision: Option<String>,
}

const SOURCE_COLUMNS: &str = "s.id, s.uri, s.kind, s.title, s.authority, s.category, \
     s.game_version, s.published_at, s.retrieved_at, s.content_hash, s.origin, s.revision";

fn source_from_row(row: &rusqlite::Row<'_>, offset: usize) -> rusqlite::Result<SourceRow> {
    Ok(SourceRow {
        id: row.get(offset)?,
        uri: row.get(offset + 1)?,
        kind: row.get(offset + 2)?,
        title: row.get(offset + 3)?,
        authority: row.get(offset + 4)?,
        category: row.get(offset + 5)?,
        game_version: row.get(offset + 6)?,
        published_at: row.get(offset + 7)?,
        retrieved_at: row.get(offset + 8)?,
        content_hash: row.get(offset + 9)?,
        origin: row.get(offset + 10)?,
        revision: row.get(offset + 11)?,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct Stats {
    pub sources: i64,
    pub chunks: i64,
    pub facts: i64,
    pub embedding_model: Option<String>,
}

/// A stored chunk together with the source it came from.
#[derive(Debug, Clone, Serialize)]
pub struct StoredChunk {
    pub chunk_id: i64,
    pub section: String,
    pub text: String,
    pub source: SourceRow,
}

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)
            .with_context(|| format!("opening knowledge base {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        prepare(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    #[cfg(test)]
    pub fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        prepare(&conn)?;
        Ok(Self {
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

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    pub fn source_by_uri(&self, uri: &str) -> Result<Option<SourceRow>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {SOURCE_COLUMNS} FROM sources s WHERE s.uri = ?1"),
                [uri],
                |row| source_from_row(row, 0),
            )
            .optional()?)
    }

    pub fn source_by_id(&self, id: i64) -> Result<Option<SourceRow>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {SOURCE_COLUMNS} FROM sources s WHERE s.id = ?1"),
                [id],
                |row| source_from_row(row, 0),
            )
            .optional()?)
    }

    /// A source with the same content under a different address, if any.
    ///
    /// The body hash ignores titles and headings, which for files come from
    /// the file name. The whole-document hash is still compared because
    /// sources stored by earlier versions have no body hash.
    pub fn duplicate_of(
        &self,
        content_hash: &str,
        body_hash: &str,
        other_than_uri: &str,
    ) -> Result<Option<SourceRow>> {
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {SOURCE_COLUMNS} FROM sources s
                     WHERE (s.body_hash = ?2 OR s.content_hash = ?1) AND s.uri <> ?3
                     ORDER BY s.id LIMIT 1"
                ),
                [content_hash, body_hash, other_than_uri],
                |row| source_from_row(row, 0),
            )
            .optional()?)
    }

    pub fn list_sources(&self) -> Result<Vec<SourceRow>> {
        let conn = self.conn();
        let mut statement = conn.prepare(&format!(
            "SELECT {SOURCE_COLUMNS} FROM sources s ORDER BY s.title COLLATE NOCASE"
        ))?;
        let rows = statement.query_map([], |row| source_from_row(row, 0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn sources_by_origin(&self, origin: &str) -> Result<Vec<SourceRow>> {
        let conn = self.conn();
        let mut statement = conn.prepare(&format!(
            "SELECT {SOURCE_COLUMNS} FROM sources s WHERE s.origin = ?1"
        ))?;
        let rows = statement.query_map([origin], |row| source_from_row(row, 0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Marks an unchanged source as checked just now.
    pub fn touch(&self, id: i64, retrieved_at: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE sources SET retrieved_at = ?2 WHERE id = ?1",
            params![id, retrieved_at],
        )?;
        Ok(())
    }

    /// Saves the metadata of a document whose content is already stored, so
    /// a new revision marker or a corrected authority, category or version
    /// is kept without embedding the same text again. A field the document
    /// leaves empty keeps its stored value: reading a source again must not
    /// erase what was set when it was added.
    pub fn update_metadata(
        &self,
        id: i64,
        document: &Document,
        body_hash: &str,
        retrieved_at: &str,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE sources SET kind = ?2, authority = ?3,
                                category = COALESCE(?4, category),
                                game_version = COALESCE(?5, game_version),
                                published_at = COALESCE(?6, published_at),
                                origin = COALESCE(?7, origin),
                                revision = COALESCE(?8, revision),
                                body_hash = ?9, retrieved_at = ?10
             WHERE id = ?1",
            params![
                id,
                document.kind,
                document.authority,
                document.category,
                document.game_version,
                document.published_at,
                document.origin,
                document.revision,
                body_hash,
                retrieved_at,
            ],
        )?;
        tx.execute("DELETE FROM skipped WHERE uri = ?1", [&document.uri])?;
        tx.commit()?;
        Ok(())
    }

    /// Records that a page was read at `revision` and not stored. For a
    /// duplicate, `twin` is the source holding the same content.
    pub fn record_skipped(
        &self,
        uri: &str,
        origin: Option<&str>,
        revision: &str,
        outcome: &str,
        twin: Option<&SourceRow>,
    ) -> Result<()> {
        self.conn().execute(
            "INSERT INTO skipped (uri, origin, revision, outcome, twin, twin_hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(uri) DO UPDATE SET origin = excluded.origin,
                 revision = excluded.revision, outcome = excluded.outcome,
                 twin = excluded.twin, twin_hash = excluded.twin_hash",
            params![
                uri,
                origin,
                revision,
                outcome,
                twin.map(|twin| twin.uri.as_str()),
                twin.map(|twin| twin.content_hash.as_str()),
            ],
        )?;
        Ok(())
    }

    pub fn skipped(&self, uri: &str) -> Result<Option<Skipped>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT revision, outcome, twin, twin_hash FROM skipped WHERE uri = ?1",
                [uri],
                |row| {
                    Ok(Skipped {
                        revision: row.get(0)?,
                        outcome: row.get(1)?,
                        twin: row.get(2)?,
                        twin_hash: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Forgets the skipped pages of a collection that it no longer lists.
    pub fn prune_skipped(&self, origin: &str, live: &[String]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let recorded: Vec<String> = {
            let mut statement = tx.prepare("SELECT uri FROM skipped WHERE origin = ?1")?;
            let rows = statement.query_map([origin], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for uri in recorded.iter().filter(|uri| !live.contains(uri)) {
            tx.execute("DELETE FROM skipped WHERE uri = ?1", [uri])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Replaces the record of which entities a collection lists.
    pub fn set_listed_entities(
        &self,
        origin: &str,
        kind: &str,
        subjects: &[String],
        listed_at: &str,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM listed_entities WHERE origin = ?1 AND kind = ?2",
            [origin, kind],
        )?;
        for subject in subjects {
            tx.execute(
                "INSERT OR IGNORE INTO listed_entities (origin, kind, subject, listed_at)
                 VALUES (?1, ?2, ?3, ?4)",
                [origin, kind, subject.as_str(), listed_at],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Which entities the collections listed at their last sync, and which
    /// of them the knowledge base holds facts of `kind` for. A table built
    /// from those facts is complete only when nothing listed is missing.
    pub fn entity_completeness(&self, kind: &str) -> Result<EntityCompleteness> {
        let conn = self.conn();
        let column = |sql: &str| -> rusqlite::Result<Vec<String>> {
            let mut statement = conn.prepare(sql)?;
            let rows = statement.query_map([kind], |row| row.get(0))?;
            rows.collect()
        };
        let listed = column(
            "SELECT DISTINCT subject FROM listed_entities WHERE kind = ?1 ORDER BY subject",
        )?;
        let stored = column("SELECT DISTINCT subject FROM facts WHERE kind = ?1 ORDER BY subject")?;
        // A listed page that is stored under its collection, with or without
        // facts: what separates "imported but unreadable" from "not imported".
        let imported = column(
            "SELECT DISTINCT l.subject FROM listed_entities l
             JOIN sources s ON s.origin = l.origin AND s.title = l.subject
             WHERE l.kind = ?1",
        )?;
        let listed_at = conn
            .query_row(
                "SELECT MAX(listed_at) FROM listed_entities WHERE kind = ?1",
                [kind],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let (mut without_facts, mut not_imported) = (Vec::new(), Vec::new());
        for entity in listed.iter().filter(|entity| !stored.contains(entity)) {
            if imported.contains(entity) {
                without_facts.push(entity.clone());
            } else {
                not_imported.push(entity.clone());
            }
        }
        Ok(EntityCompleteness {
            listed,
            stored,
            without_facts,
            not_imported,
            listed_at,
        })
    }

    /// Writes a document and its embedded chunks, replacing any earlier
    /// version stored under the same address. All or nothing.
    pub fn write_document(
        &self,
        document: &Document,
        content_hash: &str,
        body_hash: &str,
        retrieved_at: &str,
        chunks: &[(Chunk, Vec<f32>)],
    ) -> Result<i64> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if let Some(old_id) = tx
            .query_row(
                "SELECT id FROM sources WHERE uri = ?1",
                [&document.uri],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
        {
            delete_source(&tx, old_id)?;
        }
        tx.execute(
            "INSERT INTO sources (uri, kind, title, authority, category, game_version,
                                  published_at, retrieved_at, content_hash, origin, revision,
                                  body_hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                document.uri,
                document.kind,
                document.title,
                document.authority,
                document.category,
                document.game_version,
                document.published_at,
                retrieved_at,
                content_hash,
                document.origin,
                document.revision,
                body_hash,
            ],
        )?;
        let source_id = tx.last_insert_rowid();
        tx.execute("DELETE FROM skipped WHERE uri = ?1", [&document.uri])?;
        for (seq, (chunk, embedding)) in chunks.iter().enumerate() {
            tx.execute(
                "INSERT INTO chunks (source_id, seq, section, text, embedding)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    source_id,
                    seq as i64,
                    chunk.section,
                    chunk.text,
                    to_blob(embedding)
                ],
            )?;
            tx.execute(
                "INSERT INTO chunks_fts (rowid, title, section, text) VALUES (?1, ?2, ?3, ?4)",
                params![
                    tx.last_insert_rowid(),
                    document.title,
                    chunk.section,
                    chunk.text
                ],
            )?;
        }
        for Fact {
            kind,
            subject,
            value,
        } in &document.facts
        {
            tx.execute(
                "INSERT INTO facts (source_id, kind, subject, value) VALUES (?1, ?2, ?3, ?4)",
                params![source_id, kind, subject, value],
            )?;
        }
        tx.commit()?;
        Ok(source_id)
    }

    /// Removes a source and everything derived from it.
    pub fn remove_source(&self, id: i64) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let removed = delete_source(&tx, id)?;
        tx.commit()?;
        Ok(removed)
    }

    /// Folds everything into the one database file and shrinks it, so the
    /// file can be copied or shipped by itself. The write-ahead log stays
    /// off for this connection afterwards.
    pub fn seal(&self) -> Result<()> {
        let conn = self.conn();
        conn.pragma_update(None, "journal_mode", "DELETE")?;
        conn.execute_batch("VACUUM")?;
        Ok(())
    }

    /// A short identifier for what the knowledge base holds: it changes
    /// whenever a source is added, removed or its content changes, and is
    /// the same for the same content on any computer.
    pub fn version(&self) -> Result<String> {
        let conn = self.conn();
        let mut statement = conn.prepare("SELECT uri, content_hash FROM sources ORDER BY uri")?;
        let mut rows = statement.query([])?;
        let mut hasher = Sha256::new();
        while let Some(row) = rows.next()? {
            hasher.update(row.get::<_, String>(0)?.as_bytes());
            hasher.update([0]);
            hasher.update(row.get::<_, String>(1)?.as_bytes());
            hasher.update([0]);
        }
        Ok(hasher
            .finalize()
            .iter()
            .take(6)
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }

    pub fn stats(&self) -> Result<Stats> {
        let conn = self.conn();
        let count = |table: &str| -> rusqlite::Result<i64> {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
        };
        let stats = Stats {
            sources: count("sources")?,
            chunks: count("chunks")?,
            facts: count("facts")?,
            embedding_model: None,
        };
        drop(conn);
        Ok(Stats {
            embedding_model: self.meta("embedding_model")?,
            ..stats
        })
    }

    /// Every `(subject, value, source)` fact of one kind.
    pub fn facts(&self, kind: &str) -> Result<Vec<(String, String, SourceRow)>> {
        let conn = self.conn();
        let mut statement = conn.prepare(&format!(
            "SELECT f.subject, f.value, {SOURCE_COLUMNS}
             FROM facts f JOIN sources s ON s.id = f.source_id
             WHERE f.kind = ?1 ORDER BY f.subject"
        ))?;
        let rows = statement.query_map([kind], |row| {
            Ok((row.get(0)?, row.get(1)?, source_from_row(row, 2)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Chunk ids ranked by cosine similarity to `query`, best first.
    pub fn vector_ranking(&self, query: &[f32], limit: usize) -> Result<Vec<i64>> {
        let conn = self.conn();
        let mut statement = conn.prepare("SELECT id, embedding FROM chunks")?;
        let mut rows = statement.query([])?;
        let mut scored: Vec<(f32, i64)> = Vec::new();
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let blob = row.get_ref(1)?.as_blob()?;
            scored.push((dot(query, blob), id));
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        Ok(scored.into_iter().take(limit).map(|(_, id)| id).collect())
    }

    /// Chunk ids ranked by keyword relevance, best first. Title matches count
    /// most: a question that names "Deogen" should surface the Deogen page.
    pub fn keyword_ranking(&self, match_query: &str, limit: usize) -> Result<Vec<i64>> {
        if match_query.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn();
        let mut statement = conn.prepare(
            "SELECT rowid FROM chunks_fts WHERE chunks_fts MATCH ?1
             ORDER BY bm25(chunks_fts, 6.0, 2.0, 1.0) LIMIT ?2",
        )?;
        let rows = statement.query_map(params![match_query, limit as i64], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Like [`Self::vector_ranking`], over the pages that carry a fact of
    /// `kind` only (the game's ghosts, say). Each id comes with its source.
    pub fn vector_ranking_of(
        &self,
        kind: &str,
        query: &[f32],
        limit: usize,
    ) -> Result<Vec<(i64, i64)>> {
        let conn = self.conn();
        let mut statement = conn.prepare(
            "SELECT id, source_id, embedding FROM chunks
             WHERE source_id IN (SELECT source_id FROM facts WHERE kind = ?1)",
        )?;
        let mut rows = statement.query([kind])?;
        let mut scored: Vec<(f32, i64, i64)> = Vec::new();
        while let Some(row) = rows.next()? {
            let blob = row.get_ref(2)?.as_blob()?;
            scored.push((dot(query, blob), row.get(0)?, row.get(1)?));
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        Ok(scored
            .into_iter()
            .take(limit)
            .map(|(_, id, source)| (id, source))
            .collect())
    }

    /// Like [`Self::keyword_ranking`], over the pages that carry a fact of
    /// `kind` only.
    pub fn keyword_ranking_of(
        &self,
        kind: &str,
        match_query: &str,
        limit: usize,
    ) -> Result<Vec<(i64, i64)>> {
        if match_query.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn();
        let mut statement = conn.prepare(
            "SELECT chunks_fts.rowid, c.source_id FROM chunks_fts
             JOIN chunks c ON c.id = chunks_fts.rowid
             WHERE chunks_fts MATCH ?1
               AND c.source_id IN (SELECT source_id FROM facts WHERE kind = ?2)
             ORDER BY bm25(chunks_fts, 6.0, 2.0, 1.0) LIMIT ?3",
        )?;
        let rows = statement.query_map(params![match_query, kind, limit as i64], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Chunks of the wiki and the developer's own sources only, ranked by
    /// similarity to `query`, best first, each with its similarity.
    ///
    /// With `title`, only the chunks of the sources with that title, in any
    /// letter case: the passages of one named page. Notes taken from videos
    /// and forum posts, and the player's own files, are never returned,
    /// because this ranking is what notes are checked against. That holds
    /// for notes stored with the wiki's authority too: a source of the kind
    /// "notes" is never a reference. A chunk whose vector cannot be compared
    /// with `query` (another length, so another model) is left out as well.
    pub fn reference_ranking(
        &self,
        title: Option<&str>,
        query: &[f32],
        limit: usize,
    ) -> Result<Vec<(f32, i64)>> {
        let conn = self.conn();
        let mut statement = conn.prepare(
            "SELECT c.id, c.embedding FROM chunks c JOIN sources s ON s.id = c.source_id
             WHERE s.authority IN ('wiki', 'official')
               AND s.kind <> 'notes'
               AND (?1 IS NULL OR s.title = ?1 COLLATE NOCASE)",
        )?;
        let mut rows = statement.query([title])?;
        let mut scored: Vec<(f32, i64)> = Vec::new();
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let blob = row.get_ref(1)?.as_blob()?;
            let score = dot(query, blob);
            if score.is_finite() {
                scored.push((score, id));
            }
        }
        // Ties broken by id so the passages read are the same run to run.
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        scored.truncate(limit);
        Ok(scored)
    }

    pub fn chunk(&self, chunk_id: i64) -> Result<Option<StoredChunk>> {
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT c.id, c.section, c.text, {SOURCE_COLUMNS}
                     FROM chunks c JOIN sources s ON s.id = c.source_id WHERE c.id = ?1"
                ),
                [chunk_id],
                |row| {
                    Ok(StoredChunk {
                        chunk_id: row.get(0)?,
                        section: row.get(1)?,
                        text: row.get(2)?,
                        source: source_from_row(row, 3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Every patch-notes source that names the version it describes.
    pub fn versioned_updates(&self) -> Result<Vec<SourceRow>> {
        let conn = self.conn();
        let mut statement = conn.prepare(&format!(
            "SELECT {SOURCE_COLUMNS} FROM sources s
             WHERE s.category = 'updates' AND s.game_version IS NOT NULL"
        ))?;
        let rows = statement.query_map([], |row| source_from_row(row, 0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The first `limit` chunks of a source, in document order.
    pub fn leading_chunks(&self, source_id: i64, limit: usize) -> Result<Vec<StoredChunk>> {
        let conn = self.conn();
        let mut statement = conn.prepare(&format!(
            "SELECT c.id, c.section, c.text, {SOURCE_COLUMNS}
             FROM chunks c JOIN sources s ON s.id = c.source_id
             WHERE c.source_id = ?1 ORDER BY c.seq LIMIT ?2"
        ))?;
        let rows = statement.query_map(params![source_id, limit as i64], |row| {
            Ok(StoredChunk {
                chunk_id: row.get(0)?,
                section: row.get(1)?,
                text: row.get(2)?,
                source: source_from_row(row, 3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every chunk as `(id, title, section, text)`, for re-embedding.
    pub fn all_chunk_texts(&self) -> Result<Vec<(i64, String, String, String)>> {
        let conn = self.conn();
        let mut statement = conn.prepare(
            "SELECT c.id, s.title, c.section, c.text
             FROM chunks c JOIN sources s ON s.id = c.source_id ORDER BY c.id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_embeddings(&self, embeddings: &[(i64, Vec<f32>)]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for (id, embedding) in embeddings {
            tx.execute(
                "UPDATE chunks SET embedding = ?2 WHERE id = ?1",
                params![id, to_blob(embedding)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn delete_source(tx: &rusqlite::Transaction<'_>, id: i64) -> Result<bool> {
    // The full-text index is not covered by the foreign key cascade.
    tx.execute(
        "DELETE FROM chunks_fts WHERE rowid IN (SELECT id FROM chunks WHERE source_id = ?1)",
        [id],
    )?;
    Ok(tx.execute("DELETE FROM sources WHERE id = ?1", [id])? > 0)
}

fn to_blob(embedding: &[f32]) -> Vec<u8> {
    embedding
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

/// Dot product of a query vector and a stored little-endian `f32` blob. Both
/// are unit length, so this is the cosine similarity. A length mismatch means
/// the blob came from a different embedding model and can never match.
fn dot(query: &[f32], blob: &[u8]) -> f32 {
    if blob.len() != query.len() * 4 {
        return f32::NEG_INFINITY;
    }
    query
        .iter()
        .zip(blob.chunks_exact(4))
        .map(|(q, bytes)| q * f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The schema as it was before body hashes, skipped pages and entity
    /// listings were added.
    const OLD_SCHEMA: &str = "
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE sources (
    id           INTEGER PRIMARY KEY,
    uri          TEXT NOT NULL UNIQUE,
    kind         TEXT NOT NULL,
    title        TEXT NOT NULL,
    authority    TEXT NOT NULL,
    category     TEXT,
    game_version TEXT,
    published_at TEXT,
    retrieved_at TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    origin       TEXT,
    revision     TEXT
);
CREATE INDEX sources_hash ON sources(content_hash);
CREATE INDEX sources_origin ON sources(origin);
CREATE TABLE chunks (
    id        INTEGER PRIMARY KEY,
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    seq       INTEGER NOT NULL,
    section   TEXT NOT NULL,
    text      TEXT NOT NULL,
    embedding BLOB NOT NULL
);
CREATE INDEX chunks_source ON chunks(source_id);
CREATE VIRTUAL TABLE chunks_fts USING fts5(title, section, text, tokenize = 'porter unicode61');
CREATE TABLE facts (
    id        INTEGER PRIMARY KEY,
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    kind      TEXT NOT NULL,
    subject   TEXT NOT NULL,
    value     TEXT NOT NULL
);
INSERT INTO sources (uri, kind, title, authority, retrieved_at, content_hash, origin, revision)
VALUES ('https://wiki/Wraith', 'wiki', 'Wraith', 'wiki', '2026-01-01T00:00:00Z', 'old-hash',
        'https://wiki/api.php', '5');
INSERT INTO facts (source_id, kind, subject, value) VALUES (1, 'entity_traits', 'Wraith', '[]');
";

    #[test]
    fn a_database_from_before_body_hashes_is_brought_up_to_date() {
        let dir = std::env::temp_dir().join(format!("spectre-kb-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("kb.sqlite");
        Connection::open(&path)
            .unwrap()
            .execute_batch(OLD_SCHEMA)
            .unwrap();

        // Opened twice: the second time there is nothing left to add.
        drop(Store::open(&path).unwrap());
        let store = Store::open(&path).unwrap();

        let kept = store.source_by_uri("https://wiki/Wraith").unwrap().unwrap();
        assert_eq!(kept.revision.as_deref(), Some("5"));
        // A source stored without a body hash is still found by its old hash.
        let twin = store
            .duplicate_of("old-hash", "any-body-hash", "https://wiki/Copy")
            .unwrap()
            .unwrap();
        assert_eq!(twin.uri, kept.uri);
        assert!(store
            .duplicate_of("new-hash", "any-body-hash", "https://wiki/Copy")
            .unwrap()
            .is_none());

        // The tables added since work on the old file.
        store
            .record_skipped("https://wiki/Copy", None, "2", "duplicate", Some(&kept))
            .unwrap();
        let skipped = store.skipped("https://wiki/Copy").unwrap().unwrap();
        assert_eq!(skipped.twin_hash.as_deref(), Some("old-hash"));
        store
            .set_listed_entities(
                "https://wiki/api.php",
                "entity_traits",
                &["Wraith".to_string()],
                "2026-01-02T00:00:00Z",
            )
            .unwrap();
        assert!(store
            .entity_completeness("entity_traits")
            .unwrap()
            .is_complete());

        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
