//! The knowledge base: storing ingested documents and retrieving the chunks
//! that best answer a question.

pub mod chunk;
pub mod store;

use std::collections::HashMap;
use std::sync::OnceLock;

use anyhow::{bail, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ollama::Ollama;
use crate::paths;
use chunk::{chunk_sections, Chunk};
use store::{SourceRow, Store, StoredChunk};

/// A source after extraction, ready to be chunked, embedded and stored.
#[derive(Debug, Clone, Default)]
pub struct Document {
    /// Canonical address: the original URL, a `file://` path, or `note:<id>`.
    pub uri: String,
    /// wiki, web, youtube, steam_news, pdf, docx, text, markdown, csv,
    /// spreadsheet or note.
    pub kind: String,
    pub title: String,
    /// official, wiki, community or user.
    pub authority: String,
    pub category: Option<String>,
    pub game_version: Option<String>,
    pub published_at: Option<String>,
    /// The collection this came from (a wiki's API address, say), so the
    /// collection can be updated or removed as a whole.
    pub origin: Option<String>,
    /// Upstream revision marker, used to skip unchanged pages cheaply.
    pub revision: Option<String>,
    pub sections: Vec<Section>,
    pub facts: Vec<Fact>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub heading: String,
    pub text: String,
}

/// A structured statement lifted out of a document, such as which evidence a
/// ghost has. `value` is JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    pub kind: String,
    pub subject: String,
    pub value: String,
}

/// What happened to a document handed to [`KnowledgeBase::ingest`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Ingested {
    Added {
        chunks: usize,
    },
    Updated {
        chunks: usize,
    },
    Unchanged,
    /// Same content already stored under another address.
    Duplicate {
        of: String,
    },
    /// Extraction produced no text.
    Empty,
}

/// A retrieved chunk with its fused relevance score.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hit {
    pub chunk_id: i64,
    pub section: String,
    pub text: String,
    pub score: f32,
    pub source: HitSource,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HitSource {
    pub id: i64,
    pub uri: String,
    pub kind: String,
    pub title: String,
    pub authority: String,
    pub category: Option<String>,
    pub game_version: Option<String>,
    pub published_at: Option<String>,
    pub retrieved_at: String,
}

impl From<SourceRow> for HitSource {
    fn from(row: SourceRow) -> Self {
        Self {
            id: row.id,
            uri: row.uri,
            kind: row.kind,
            title: row.title,
            authority: row.authority,
            category: row.category,
            game_version: row.game_version,
            published_at: row.published_at,
            retrieved_at: row.retrieved_at,
        }
    }
}

pub struct KnowledgeBase {
    pub store: Store,
    ollama: Ollama,
    embedding_model: String,
}

/// How many candidates each ranking contributes before fusion.
const CANDIDATES: usize = 40;
/// Texts per embedding request.
const EMBED_BATCH: usize = 32;
/// At most this many chunks of one source in a result, so a single long page
/// cannot crowd out a second opinion.
const MAX_PER_SOURCE: usize = 3;

impl KnowledgeBase {
    pub fn open(game_id: &str, ollama: Ollama, embedding_model: &str) -> Result<Self> {
        let store = Store::open(&paths::kb_file(game_id)?)?;
        Ok(Self {
            store,
            ollama,
            embedding_model: embedding_model.to_string(),
        })
    }

    /// Vectors from different models are not comparable, so a knowledge base
    /// is tied to the model that built it until it is reindexed.
    fn check_embedding_model(&self) -> Result<()> {
        match self.store.meta("embedding_model")? {
            Some(stored) if stored != self.embedding_model => bail!(
                "this knowledge base was embedded with '{stored}' but settings now say '{}'. \
                 Run `spectre-kb reindex` to re-embed it.",
                self.embedding_model
            ),
            _ => Ok(()),
        }
    }

    async fn embed_documents(&self, title: &str, chunks: &[Chunk]) -> Result<Vec<Vec<f32>>> {
        let (document_prefix, _) = embedding_prefixes(&self.embedding_model);
        let mut embeddings = Vec::with_capacity(chunks.len());
        for batch in chunks.chunks(EMBED_BATCH) {
            let inputs: Vec<String> = batch
                .iter()
                .map(|chunk| embedding_text(document_prefix, title, &chunk.section, &chunk.text))
                .collect();
            embeddings.extend(self.ollama.embed(&self.embedding_model, &inputs).await?);
        }
        Ok(embeddings)
    }

    /// Stores a document unless the same content is already present.
    pub async fn ingest(&self, document: &Document) -> Result<Ingested> {
        self.check_embedding_model()?;
        let chunks = chunk_sections(&document.sections);
        if chunks.is_empty() {
            return Ok(Ingested::Empty);
        }
        let hash = content_hash(document);
        let now = now();
        let existing = self.store.source_by_uri(&document.uri)?;
        if let Some(existing) = &existing {
            if existing.content_hash == hash {
                self.store.touch(existing.id, &now)?;
                return Ok(Ingested::Unchanged);
            }
        }
        if let Some(twin) = self.store.source_by_hash(&hash, &document.uri)? {
            return Ok(Ingested::Duplicate { of: twin.uri });
        }
        let embeddings = self.embed_documents(&document.title, &chunks).await?;
        let count = chunks.len();
        let embedded: Vec<(Chunk, Vec<f32>)> = chunks.into_iter().zip(embeddings).collect();
        self.store
            .write_document(document, &hash, &now, &embedded)?;
        self.store
            .set_meta("embedding_model", &self.embedding_model)?;
        Ok(if existing.is_some() {
            Ingested::Updated { chunks: count }
        } else {
            Ingested::Added { chunks: count }
        })
    }

    /// Re-embeds every chunk with the currently configured model.
    pub async fn reindex(&self, mut progress: impl FnMut(usize, usize)) -> Result<usize> {
        let (document_prefix, _) = embedding_prefixes(&self.embedding_model);
        let rows = self.store.all_chunk_texts()?;
        let total = rows.len();
        let mut done = 0;
        for batch in rows.chunks(EMBED_BATCH) {
            let inputs: Vec<String> = batch
                .iter()
                .map(|(_, title, section, text)| {
                    embedding_text(document_prefix, title, section, text)
                })
                .collect();
            let embeddings = self.ollama.embed(&self.embedding_model, &inputs).await?;
            let updates: Vec<(i64, Vec<f32>)> =
                batch.iter().map(|row| row.0).zip(embeddings).collect();
            self.store.set_embeddings(&updates)?;
            done += batch.len();
            progress(done, total);
        }
        self.store
            .set_meta("embedding_model", &self.embedding_model)?;
        Ok(total)
    }

    /// Hybrid retrieval: semantic and keyword rankings fused, then adjusted
    /// for authority and game version.
    ///
    /// `pinned_version` is the version the player is on, when they set one.
    pub async fn search(
        &self,
        question: &str,
        top_k: usize,
        pinned_version: Option<&str>,
    ) -> Result<Vec<Hit>> {
        self.check_embedding_model()?;
        let (_, query_prefix) = embedding_prefixes(&self.embedding_model);
        let query = self
            .ollama
            .embed(
                &self.embedding_model,
                &[format!("{query_prefix}{question}")],
            )
            .await?
            .pop()
            .unwrap_or_default();

        let by_vector = self.store.vector_ranking(&query, CANDIDATES)?;
        let by_keyword = self
            .store
            .keyword_ranking(&fts_query(question), CANDIDATES)?;

        // Reciprocal rank fusion: robust to the two rankings' incomparable scores.
        let mut fused: HashMap<i64, f32> = HashMap::new();
        for ranking in [&by_vector, &by_keyword] {
            for (rank, id) in ranking.iter().enumerate() {
                *fused.entry(*id).or_default() += 1.0 / (60.0 + rank as f32);
            }
        }

        let mut candidates: Vec<(f32, StoredChunk)> = Vec::new();
        for (id, score) in fused {
            if let Some(chunk) = self.store.chunk(id)? {
                candidates.push((score, chunk));
            }
        }
        adjust_scores(&mut candidates, question, pinned_version);
        // Ties broken by id so results are stable run to run.
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.chunk_id.cmp(&b.1.chunk_id)));

        // "What changed in the latest update" cannot be answered by
        // similarity alone: every patch note is equally similar. The newest
        // version's notes are looked up directly and placed first.
        if asks_about_latest(question) {
            let mut newest = self.newest_update_chunks(pinned_version)?;
            newest.extend(candidates);
            candidates = newest;
        }

        let mut per_source: HashMap<i64, usize> = HashMap::new();
        let mut hits: Vec<Hit> = Vec::new();
        for (score, chunk) in candidates {
            if hits.iter().any(|hit| hit.chunk_id == chunk.chunk_id) {
                continue;
            }
            let seen = per_source.entry(chunk.source.id).or_default();
            if *seen >= MAX_PER_SOURCE {
                continue;
            }
            *seen += 1;
            hits.push(Hit {
                chunk_id: chunk.chunk_id,
                section: chunk.section,
                text: chunk.text,
                score,
                source: chunk.source.into(),
            });
            if hits.len() == top_k {
                break;
            }
        }
        Ok(hits)
    }
}

impl KnowledgeBase {
    /// The opening chunks of the patch notes for the newest game version
    /// (no newer than `pinned_version`, when one is set), official first.
    ///
    /// "Newest" is decided by the publication date of official notes where
    /// there are any, because version numbers alone can mislead: a game that
    /// renumbered its releases has old versions that sort above new ones.
    /// Only without official notes does the highest version number win.
    fn newest_update_chunks(
        &self,
        pinned_version: Option<&str>,
    ) -> Result<Vec<(f32, StoredChunk)>> {
        let pinned = pinned_version.filter(|v| !v.is_empty()).map(version_key);
        let version_of =
            |source: &SourceRow| version_key(source.game_version.as_deref().unwrap_or_default());
        let updates: Vec<SourceRow> = self
            .store
            .versioned_updates()?
            .into_iter()
            .filter(|source| {
                pinned
                    .as_ref()
                    .is_none_or(|pinned| version_of(source) <= *pinned)
            })
            .collect();
        let newest_official = updates
            .iter()
            .filter(|source| source.authority == "official" && source.published_at.is_some())
            .max_by(|a, b| a.published_at.cmp(&b.published_at));
        let Some(newest) = newest_official
            .map(version_of)
            .or_else(|| updates.iter().map(version_of).max())
        else {
            return Ok(Vec::new());
        };
        let mut chunks = Vec::new();
        for source in updates.iter().filter(|source| version_of(source) == newest) {
            chunks.extend(self.store.leading_chunks(source.id, MAX_PER_SOURCE)?);
        }
        chunks.sort_by_key(|chunk| chunk.source.authority != "official");
        Ok(chunks.into_iter().map(|chunk| (f32::MAX, chunk)).collect())
    }
}

/// Version- and authority-aware score adjustments.
///
/// Patch notes describe the game as it was on one day, so for an ordinary
/// "how does X work" question an old patch note is more likely to mislead
/// than help. They are pushed down unless the question is about changes, in
/// which case they are pulled up with the newest first.
fn adjust_scores(
    candidates: &mut [(f32, StoredChunk)],
    question: &str,
    pinned_version: Option<&str>,
) {
    let about_changes = asks_about_changes(question);
    let pinned = pinned_version.filter(|v| !v.is_empty()).map(version_key);

    let mut patch_versions: Vec<Vec<u32>> = candidates
        .iter()
        .filter(|(_, chunk)| chunk.source.category.as_deref() == Some("updates"))
        .filter_map(|(_, chunk)| chunk.source.game_version.as_deref().map(version_key))
        .collect();
    patch_versions.sort();
    patch_versions.dedup();
    patch_versions.reverse();

    for (score, chunk) in candidates.iter_mut() {
        let source = &chunk.source;
        let version = source.game_version.as_deref().map(version_key);
        match source.authority.as_str() {
            "official" => *score *= 1.1,
            "community" => *score *= 0.95,
            _ => {}
        }
        if source.category.as_deref() == Some("updates") {
            if about_changes {
                *score *= 1.15;
                if let Some(newness) = version
                    .as_ref()
                    .and_then(|v| patch_versions.iter().position(|other| other == v))
                {
                    *score += 1.0 / (60.0 + newness as f32);
                }
            } else {
                *score *= 0.5;
            }
        }
        // Material written for a later version than the one being played.
        if let (Some(pinned), Some(version)) = (&pinned, &version) {
            if version > pinned {
                *score *= 0.5;
            }
        }
    }
}

fn asks_about_changes(question: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN
        .get_or_init(|| {
            Regex::new(
                r"(?i)\b(patch(es|ed)?|updates?|updated|versions?|chang(e|es|ed)|new|newest|latest|recent(ly)?|nerf(ed)?|buff(ed)?|added|removed|reworked?)\b",
            )
            .expect("valid pattern")
        })
        .is_match(question)
}

fn asks_about_latest(question: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN
        .get_or_init(|| {
            Regex::new(
                r"(?i)\b(latest|newest|most recent|last|current|recent)\b.*\b(updates?|patch(es)?|version|changes|hotfix)\b|\b(updates?|patch(es)?|version)\b.*\b(latest|newest|most recent)\b|\bwhat('s| is| has)? ?(new|changed)\b",
            )
            .expect("valid pattern")
        })
        .is_match(question)
}

/// "0.9.0.10" → [0, 9, 0, 10], so versions order numerically. Trailing
/// zeros are dropped, so "0.21.0.0" and "0.21.0" are the same version.
pub fn version_key(version: &str) -> Vec<u32> {
    let mut key: Vec<u32> = version
        .trim_start_matches(['v', 'V'])
        .split('.')
        .map(|part| {
            part.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .unwrap_or(0)
        })
        .collect();
    while key.last() == Some(&0) {
        key.pop();
    }
    key
}

/// Builds an FTS5 query matching any meaningful word of the question.
fn fts_query(question: &str) -> String {
    const STOPWORDS: &[&str] = &[
        "the", "a", "an", "is", "are", "was", "do", "does", "did", "what", "which", "who", "how",
        "when", "where", "why", "can", "could", "would", "should", "of", "to", "in", "on", "at",
        "for", "with", "and", "or", "it", "its", "i", "me", "my", "we", "you", "that", "this",
        "be", "have", "has", "if", "about", "tell", "there", "any", "from", "by", "as", "so",
    ];
    let mut words: Vec<String> = Vec::new();
    for word in question
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|word| word.len() >= 2 && !STOPWORDS.contains(&word.as_str()))
    {
        if !words.contains(&word) {
            words.push(word);
        }
    }
    words
        .iter()
        .map(|word| format!("\"{word}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// Task prefixes some embedding models are trained with.
fn embedding_prefixes(model: &str) -> (&'static str, &'static str) {
    if model.starts_with("nomic-embed-text") {
        ("search_document: ", "search_query: ")
    } else {
        ("", "")
    }
}

/// The title and section travel with the text so a chunk that only says "it
/// hunts at 60% sanity" is still embedded as being about its ghost.
fn embedding_text(prefix: &str, title: &str, section: &str, text: &str) -> String {
    if section.is_empty() || section == title {
        format!("{prefix}{title}\n{text}")
    } else {
        format!("{prefix}{title} - {section}\n{text}")
    }
}

fn content_hash(document: &Document) -> String {
    let mut hasher = Sha256::new();
    hasher.update(document.title.as_bytes());
    for section in &document.sections {
        hasher.update([0]);
        hasher.update(section.heading.as_bytes());
        hasher.update([0]);
        hasher.update(section.text.as_bytes());
    }
    for fact in &document.facts {
        hasher.update([1]);
        hasher.update(fact.subject.as_bytes());
        hasher.update(fact.value.as_bytes());
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn now() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_order_numerically() {
        assert!(version_key("0.9.0.10") > version_key("0.9.0.9"));
        assert!(version_key("v0.10.0") > version_key("0.9.6.1"));
        assert_eq!(version_key("0.21.0.0"), version_key("0.21.0"));
        assert!(version_key("0.21.0.1") > version_key("0.21.0.0"));
    }

    #[test]
    fn fts_query_drops_stopwords_and_quotes_terms() {
        assert_eq!(fts_query("What does the Deogen do?"), "\"deogen\"");
        assert_eq!(fts_query("is it"), "");
    }

    #[test]
    fn detects_questions_about_the_latest_version() {
        assert!(asks_about_latest("What changed in the latest update?"));
        assert!(asks_about_latest("what's new"));
        assert!(asks_about_latest("which patch is the newest"));
        assert!(!asks_about_latest("did an update change the deogen"));
        assert!(!asks_about_latest("how fast is a revenant"));
    }

    #[test]
    fn detects_questions_about_changes() {
        assert!(asks_about_changes("what changed in the latest patch"));
        assert!(!asks_about_changes("how fast is a revenant"));
    }

    fn candidate(
        category: Option<&str>,
        version: Option<&str>,
        authority: &str,
    ) -> (f32, StoredChunk) {
        let source = SourceRow {
            id: 1,
            uri: "u".into(),
            kind: "wiki".into(),
            title: "t".into(),
            authority: authority.into(),
            category: category.map(Into::into),
            game_version: version.map(Into::into),
            published_at: None,
            retrieved_at: "now".into(),
            content_hash: "h".into(),
            origin: None,
            revision: None,
        };
        (
            1.0,
            StoredChunk {
                chunk_id: 1,
                section: String::new(),
                text: String::new(),
                source,
            },
        )
    }

    #[test]
    fn patch_notes_sink_for_ordinary_questions_and_rise_for_change_questions() {
        let mut ordinary = vec![
            candidate(Some("updates"), Some("0.3.0"), "wiki"),
            candidate(Some("ghosts"), None, "wiki"),
        ];
        adjust_scores(&mut ordinary, "how fast is a revenant", None);
        assert!(ordinary[0].0 < ordinary[1].0);

        let mut changes = vec![
            candidate(Some("updates"), Some("0.3.0"), "wiki"),
            candidate(Some("updates"), Some("0.11.0"), "wiki"),
            candidate(Some("ghosts"), None, "wiki"),
        ];
        adjust_scores(&mut changes, "what changed in the latest update", None);
        assert!(
            changes[1].0 > changes[0].0,
            "newer patch notes outrank older ones"
        );
        assert!(changes[0].0 > changes[2].0);
    }

    #[test]
    fn content_from_after_the_pinned_version_is_demoted() {
        let mut candidates = vec![
            candidate(Some("ghosts"), Some("0.12.0"), "wiki"),
            candidate(Some("ghosts"), Some("0.9.0"), "wiki"),
        ];
        adjust_scores(&mut candidates, "how fast is a revenant", Some("0.10.0"));
        assert!(candidates[0].0 < candidates[1].0);
    }
}
