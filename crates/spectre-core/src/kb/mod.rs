//! The knowledge base: storing ingested documents and retrieving the chunks
//! that best answer a question.

pub mod chunk;
pub mod pack;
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
/// Candidates per ranking when whole pages of one kind are ranked.
const PAGE_CANDIDATES: usize = 100;
/// Texts per embedding request.
const EMBED_BATCH: usize = 32;
/// At most this many chunks of one source in a result, so a single long page
/// cannot crowd out a second opinion.
const MAX_PER_SOURCE: usize = 3;
/// Prefix of the `embedding_model` value while a reindex is under way. It is
/// followed by the model being moved to.
const REINDEXING: &str = "reindexing:";

/// Whether a knowledge base's vectors can be searched with the configured
/// embedding model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexState {
    /// Every vector comes from the configured model, or there are none yet.
    Current,
    /// The vectors come from another model.
    OtherModel { stored: String },
    /// A reindex towards `target` stopped part-way, so the vectors come
    /// from two models.
    Interrupted { target: String },
}

impl IndexState {
    /// Reads the state from the stored `embedding_model` value.
    pub fn of(stored: Option<&str>, configured: &str) -> Self {
        match stored {
            Some(stored) => match stored.strip_prefix(REINDEXING) {
                Some(target) => Self::Interrupted {
                    target: target.to_string(),
                },
                None if stored != configured => Self::OtherModel {
                    stored: stored.to_string(),
                },
                None => Self::Current,
            },
            None => Self::Current,
        }
    }

    /// True when nothing can be searched or added until a reindex finishes.
    pub fn needs_reindex(&self) -> bool {
        *self != Self::Current
    }
}

impl KnowledgeBase {
    pub fn open(game_id: &str, ollama: Ollama, embedding_model: &str) -> Result<Self> {
        let store = Store::open(&paths::kb_file(game_id)?)?;
        Ok(Self {
            store,
            ollama,
            embedding_model: embedding_model.to_string(),
        })
    }

    /// How the stored vectors stand against the configured embedding model.
    pub fn index_state(&self) -> Result<IndexState> {
        Ok(IndexState::of(
            self.store.meta("embedding_model")?.as_deref(),
            &self.embedding_model,
        ))
    }

    /// Vectors from different models are not comparable, so a knowledge base
    /// is tied to the model that built it until it is reindexed.
    fn check_embedding_model(&self) -> Result<()> {
        match self.index_state()? {
            // Some chunks carry the new model's vectors and some the old
            // one's, so no model's queries can be ranked against them all.
            IndexState::Interrupted { target } => bail!(
                "re-embedding this knowledge base with '{target}' was interrupted, so its \
                 vectors come from two models. Run setup again, or `spectre-kb reindex`, to \
                 finish it."
            ),
            IndexState::OtherModel { stored } => bail!(
                "this knowledge base was embedded with '{stored}' but settings now say '{}'. \
                 Run setup again, or `spectre-kb reindex`, to re-embed it.",
                self.embedding_model
            ),
            IndexState::Current => Ok(()),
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

    /// Remembers a document that was read and not stored, when it carries a
    /// revision, so its collection can skip it until it is edited.
    fn record_skipped(
        &self,
        document: &Document,
        outcome: &str,
        twin: Option<&SourceRow>,
    ) -> Result<()> {
        match &document.revision {
            Some(revision) => self.store.record_skipped(
                &document.uri,
                document.origin.as_deref(),
                revision,
                outcome,
                twin,
            ),
            None => Ok(()),
        }
    }

    /// Stores a document unless the same content is already present.
    ///
    /// Content and metadata are compared separately: text is embedded again
    /// only when the content changed, while the revision and metadata handed
    /// in are always saved. A field left empty keeps its stored value. A
    /// document whose content was already stored comes back as
    /// `Updated { chunks: 0 }` when its metadata was corrected.
    pub async fn ingest(&self, document: &Document) -> Result<Ingested> {
        self.check_embedding_model()?;
        let chunks = chunk_sections(&document.sections);
        if chunks.is_empty() {
            self.record_skipped(document, "empty", None)?;
            return Ok(Ingested::Empty);
        }
        let hash = content_hash(document);
        let body = body_hash(document);
        let now = now();
        let existing = self.store.source_by_uri(&document.uri)?;
        if let Some(existing) = &existing {
            if existing.content_hash == hash {
                // An empty field is not a correction: the stored value stays.
                let differs =
                    |new: &Option<String>, stored: &Option<String>| new.is_some() && new != stored;
                let corrected = existing.kind != document.kind
                    || existing.authority != document.authority
                    || differs(&document.category, &existing.category)
                    || differs(&document.game_version, &existing.game_version)
                    || differs(&document.published_at, &existing.published_at);
                self.store
                    .update_metadata(existing.id, document, &body, &now)?;
                return Ok(if corrected {
                    Ingested::Updated { chunks: 0 }
                } else {
                    Ingested::Unchanged
                });
            }
        }
        if let Some(twin) = self.store.duplicate_of(&hash, &body, &document.uri)? {
            self.record_skipped(document, "duplicate", Some(&twin))?;
            return Ok(Ingested::Duplicate { of: twin.uri });
        }
        let embeddings = self.embed_documents(&document.title, &chunks).await?;
        let count = chunks.len();
        let embedded: Vec<(Chunk, Vec<f32>)> = chunks.into_iter().zip(embeddings).collect();
        self.store
            .write_document(document, &hash, &body, &now, &embedded)?;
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
        let stored = self.store.meta("embedding_model")?;
        let mut marked = !needs_reindex_marker(stored.as_deref(), &self.embedding_model);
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
            // Marked once the model has answered and before the first batch
            // is replaced: from here a reindex that stops part-way leaves
            // vectors from two models, and the old model's name must not
            // vouch for them. A reindex that never got an embedding has
            // changed nothing and locks nothing.
            if !marked {
                self.store.set_meta(
                    "embedding_model",
                    &format!("{REINDEXING}{}", self.embedding_model),
                )?;
                marked = true;
            }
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
    /// The passages of the pages that best fit a description, among the
    /// pages carrying a fact of `kind` (the game's ghosts, say).
    ///
    /// "It does nothing while I stand in its room, what is it?" names no
    /// ghost, so a search over everything returns pages about rooms and
    /// events. Here whole pages are ranked instead, each by its three best
    /// passages, and the best passages of the leading pages are returned:
    /// two of the first page, one of each page after it.
    pub async fn search_pages_of(
        &self,
        kind: &str,
        description: &str,
        pages: usize,
    ) -> Result<Vec<Hit>> {
        self.check_embedding_model()?;
        let (_, query_prefix) = embedding_prefixes(&self.embedding_model);
        let query = self
            .ollama
            .embed(
                &self.embedding_model,
                &[format!("{query_prefix}{description}")],
            )
            .await?
            .pop()
            .unwrap_or_default();
        let by_vector = self
            .store
            .vector_ranking_of(kind, &query, PAGE_CANDIDATES)?;
        let by_keyword =
            self.store
                .keyword_ranking_of(kind, &fts_query(description), PAGE_CANDIDATES)?;

        let mut fused: HashMap<i64, (f32, i64)> = HashMap::new();
        for ranking in [&by_vector, &by_keyword] {
            for (rank, (id, source)) in ranking.iter().enumerate() {
                fused.entry(*id).or_insert((0.0, *source)).0 += 1.0 / (60.0 + rank as f32);
            }
        }
        // Best first within each page; ties broken by id to stay stable.
        let mut by_page: HashMap<i64, Vec<(f32, i64)>> = HashMap::new();
        for (id, (score, source)) in fused {
            by_page.entry(source).or_default().push((score, id));
        }
        let mut ranked: Vec<(f32, i64, Vec<(f32, i64)>)> = by_page
            .into_iter()
            .map(|(source, mut chunks)| {
                chunks.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
                let fit: f32 = chunks.iter().take(3).map(|(score, _)| score).sum();
                (fit, source, chunks)
            })
            .collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));

        let mut hits = Vec::new();
        for (position, (_, _, chunks)) in ranked.into_iter().take(pages).enumerate() {
            let take = if position == 0 { 2 } else { 1 };
            for (score, id) in chunks.into_iter().take(take) {
                if let Some(chunk) = self.store.chunk(id)? {
                    hits.push(Hit {
                        chunk_id: chunk.chunk_id,
                        section: chunk.section,
                        text: chunk.text,
                        score,
                        source: chunk.source.into(),
                    });
                }
            }
        }
        Ok(hits)
    }

    /// The vector a text is searched with. Kept apart from the lookups
    /// below so that they can be given a vector and need no embedding model.
    pub async fn query_vector(&self, text: &str) -> Result<Vec<f32>> {
        self.check_embedding_model()?;
        let (_, query_prefix) = embedding_prefixes(&self.embedding_model);
        let vector = self
            .ollama
            .embed(&self.embedding_model, &[format!("{query_prefix}{text}")])
            .await?
            .pop()
            .unwrap_or_default();
        // An empty vector is close to nothing, and a lookup with it would
        // read as "the wiki has no such passage".
        if vector.is_empty() {
            bail!(
                "the embedding model '{}' gave no vector for the text",
                self.embedding_model
            );
        }
        Ok(vector)
    }

    /// The passages of the wiki page (or developer's page) titled `title`
    /// that are closest to `vector`, best first. Empty when there is no such
    /// page.
    ///
    /// A note about the Jinn has to be read against the Jinn's own page.
    /// The ordinary search cannot promise that: other pages and earlier
    /// notes compete for its few places.
    pub fn page_passages(&self, title: &str, vector: &[f32], limit: usize) -> Result<Vec<Hit>> {
        self.reference_hits(Some(title), vector, limit, &[])
    }

    /// The wiki and developer passages closest to `vector`, best first,
    /// leaving out the chunks in `already_chosen`.
    ///
    /// Unlike [`Self::search`] this never returns notes or the player's own
    /// files, and patch notes are not pushed down: a note is checked against
    /// what the developer wrote as much as against the wiki.
    pub fn reference_passages(
        &self,
        vector: &[f32],
        limit: usize,
        already_chosen: &[i64],
    ) -> Result<Vec<Hit>> {
        self.reference_hits(None, vector, limit, already_chosen)
    }

    fn reference_hits(
        &self,
        title: Option<&str>,
        vector: &[f32],
        limit: usize,
        already_chosen: &[i64],
    ) -> Result<Vec<Hit>> {
        let ranked = self
            .store
            .reference_ranking(title, vector, limit + already_chosen.len())?;
        let mut hits = Vec::new();
        for (score, id) in ranked {
            if hits.len() == limit {
                break;
            }
            if already_chosen.contains(&id) {
                continue;
            }
            if let Some(chunk) = self.store.chunk(id)? {
                hits.push(Hit {
                    chunk_id: chunk.chunk_id,
                    section: chunk.section,
                    text: chunk.text,
                    score,
                    source: chunk.source.into(),
                });
            }
        }
        Ok(hits)
    }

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

/// Whether a reindex to `target` has to mark the knowledge base as part-way
/// before it replaces vectors. Not when the stored vectors already come from
/// `target`: old and new are then comparable however far it gets. An earlier
/// marker is left as it is.
fn needs_reindex_marker(stored: Option<&str>, target: &str) -> bool {
    match stored {
        Some(stored) => stored != target && !stored.starts_with(REINDEXING),
        None => true,
    }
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

/// Identifies the text a document says, for finding the same content under
/// another address. Titles and headings are left out because for files they
/// come from the file name, and whitespace is evened out. Facts and the game
/// version stay in: two patch notes with the same wording for different
/// versions are not the same source.
fn body_hash(document: &Document) -> String {
    let mut hasher = Sha256::new();
    for word in document
        .sections
        .iter()
        .flat_map(|section| section.text.split_whitespace())
    {
        hasher.update(word.as_bytes());
        hasher.update([b' ']);
    }
    for fact in &document.facts {
        hasher.update([1]);
        hasher.update(fact.subject.as_bytes());
        hasher.update(fact.value.as_bytes());
    }
    hasher.update([2]);
    hasher.update(
        document
            .game_version
            .as_deref()
            .unwrap_or_default()
            .as_bytes(),
    );
    hex(hasher)
}

/// Identifies the whole document, title and headings included, for telling
/// whether a stored source has changed.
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
    hex(hasher)
}

fn hex(hasher: Sha256) -> String {
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A knowledge base in a database file of its own under the temp folder,
/// with an Ollama address that cannot be reached: nothing here may embed.
#[cfg(test)]
pub(crate) mod testing {
    use std::ops::Deref;
    use std::path::PathBuf;

    use super::*;

    pub(crate) struct TempKb {
        kb: Option<KnowledgeBase>,
        dir: PathBuf,
    }

    impl TempKb {
        pub(crate) fn new(embedding_model: &str) -> Self {
            // Not an address at all, so a request fails before any
            // connection is attempted.
            Self::with_ollama(embedding_model, "no-network")
        }

        /// A knowledge base whose embeddings come from `ollama_url`, for
        /// tests that stand a stub server there.
        pub(crate) fn with_ollama(embedding_model: &str, ollama_url: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("spectre-kb-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let kb = KnowledgeBase {
                store: Store::open(&dir.join("kb.sqlite")).unwrap(),
                ollama: Ollama::new(ollama_url).unwrap(),
                embedding_model: embedding_model.to_string(),
            };
            Self { kb: Some(kb), dir }
        }

        /// Stores a document as ingest would, with a made-up vector in
        /// place of a real embedding.
        pub(crate) fn dir(&self) -> &std::path::Path {
            &self.dir
        }

        pub(crate) fn seed(&self, document: &Document) -> i64 {
            self.seed_at(document, &[&[1.0, 0.0]])
        }

        /// [`Self::seed`] with a vector for each chunk in turn, for tests
        /// that rank by similarity. The last vector is used for any chunks
        /// left over.
        pub(crate) fn seed_at(&self, document: &Document, vectors: &[&[f32]]) -> i64 {
            let chunks: Vec<(Chunk, Vec<f32>)> = chunk_sections(&document.sections)
                .into_iter()
                .enumerate()
                .map(|(index, chunk)| (chunk, vectors[index.min(vectors.len() - 1)].to_vec()))
                .collect();
            self.store
                .write_document(
                    document,
                    &content_hash(document),
                    &body_hash(document),
                    "2026-01-01T00:00:00Z",
                    &chunks,
                )
                .unwrap()
        }
    }

    impl Deref for TempKb {
        type Target = KnowledgeBase;
        fn deref(&self) -> &KnowledgeBase {
            self.kb.as_ref().expect("open until dropped")
        }
    }

    impl Drop for TempKb {
        fn drop(&mut self) {
            // The database has to be closed before its folder can go.
            self.kb.take();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    pub(crate) fn page(uri: &str, title: &str, text: &str) -> Document {
        Document {
            uri: uri.to_string(),
            kind: "wiki".into(),
            title: title.to_string(),
            authority: "wiki".into(),
            sections: vec![Section {
                heading: title.to_string(),
                text: text.to_string(),
            }],
            ..Document::default()
        }
    }
}

pub fn now() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

#[cfg(test)]
mod tests {
    use super::testing::{page, TempKb};
    use super::*;

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn ingest_saves_a_new_revision_when_the_text_is_the_same() {
        let kb = TempKb::new("model-a");
        let mut document = page(
            "https://wiki/Wraith",
            "Wraith",
            "A Wraith leaves no footprints.",
        );
        document.origin = Some("https://wiki/api.php".into());
        document.revision = Some("1".into());
        kb.seed(&document);

        document.revision = Some("2".into());
        assert_eq!(block_on(kb.ingest(&document)).unwrap(), Ingested::Unchanged);
        let stored = kb.store.source_by_uri(&document.uri).unwrap().unwrap();
        assert_eq!(stored.revision.as_deref(), Some("2"));
        assert_eq!(
            kb.store.stats().unwrap().chunks,
            1,
            "the text is not stored twice"
        );
    }

    #[test]
    fn ingest_saves_corrected_metadata_for_a_known_source() {
        let kb = TempKb::new("model-a");
        let mut document = page("file:///notes.txt", "notes", "Demons hunt early.");
        document.authority = "user".into();
        kb.seed(&document);

        document.authority = "official".into();
        document.category = Some("ghosts".into());
        document.game_version = Some("0.9.0".into());
        assert_eq!(
            block_on(kb.ingest(&document)).unwrap(),
            Ingested::Updated { chunks: 0 }
        );
        let stored = kb.store.source_by_uri(&document.uri).unwrap().unwrap();
        assert_eq!(stored.authority, "official");
        assert_eq!(stored.category.as_deref(), Some("ghosts"));
        assert_eq!(stored.game_version.as_deref(), Some("0.9.0"));
        assert_eq!(block_on(kb.ingest(&document)).unwrap(), Ingested::Unchanged);

        // Read again with nothing to say about category or version: what is
        // stored stays, and nothing counts as changed.
        document.category = None;
        document.game_version = None;
        document.revision = None;
        assert_eq!(block_on(kb.ingest(&document)).unwrap(), Ingested::Unchanged);
        let stored = kb.store.source_by_uri(&document.uri).unwrap().unwrap();
        assert_eq!(stored.category.as_deref(), Some("ghosts"));
        assert_eq!(stored.game_version.as_deref(), Some("0.9.0"));
    }

    #[test]
    fn ingest_records_the_revision_of_pages_it_does_not_store() {
        let kb = TempKb::new("model-a");
        kb.seed(&page("https://wiki/A", "A", "The same words."));

        let mut twin = page("https://wiki/B", "B", "The same words.");
        twin.origin = Some("https://wiki/api.php".into());
        twin.revision = Some("7".into());
        assert_eq!(
            block_on(kb.ingest(&twin)).unwrap(),
            Ingested::Duplicate {
                of: "https://wiki/A".into()
            }
        );
        let skipped = kb.store.skipped("https://wiki/B").unwrap().unwrap();
        assert_eq!(skipped.revision, "7");
        assert_eq!(skipped.outcome, "duplicate");
        assert_eq!(skipped.twin.as_deref(), Some("https://wiki/A"));
        let original = kb.store.source_by_uri("https://wiki/A").unwrap().unwrap();
        assert_eq!(skipped.twin_hash, Some(original.content_hash));

        let mut empty = page("https://wiki/C", "C", "  ");
        empty.revision = Some("3".into());
        assert_eq!(block_on(kb.ingest(&empty)).unwrap(), Ingested::Empty);
        let skipped = kb.store.skipped("https://wiki/C").unwrap().unwrap();
        assert_eq!(
            (skipped.revision.as_str(), skipped.outcome.as_str()),
            ("3", "empty")
        );
    }

    #[test]
    fn the_same_text_under_another_name_is_a_duplicate() {
        let kb = TempKb::new("model-a");
        let text = "Line one of the guide.\nLine two of the guide.";
        kb.seed(&page("file:///guide.txt", "guide", text));

        // A renamed copy: the title and heading follow the file name, and an
        // editor changed the line endings on the way.
        let copy = page(
            "file:///guide%20(copy).txt",
            "guide (copy)",
            "Line one of the guide.\r\nLine two of the guide.\r\n",
        );
        assert_eq!(
            block_on(kb.ingest(&copy)).unwrap(),
            Ingested::Duplicate {
                of: "file:///guide.txt".into()
            }
        );
        assert_eq!(kb.store.stats().unwrap().sources, 1);
    }

    #[test]
    fn the_same_wording_for_another_version_is_not_a_duplicate() {
        let mut first = page("https://steam/1", "Hotfix v0.9.1", "Fixed some bugs.");
        first.game_version = Some("0.9.1".into());
        let mut second = page("https://steam/2", "Hotfix v0.9.2", "Fixed some bugs.");
        second.game_version = Some("0.9.2".into());
        assert_ne!(body_hash(&first), body_hash(&second));
        // A changed title alone still counts as a change to a stored source.
        let renamed = page("https://steam/1", "Hotfix", "Fixed some bugs.");
        assert_ne!(content_hash(&first), content_hash(&renamed));
    }

    #[test]
    fn an_interrupted_reindex_is_refused_under_either_model() {
        let old = TempKb::new("model-a");
        old.seed(&page("https://wiki/A", "A", "Some text."));
        old.store.set_meta("embedding_model", "model-a").unwrap();

        // The move to model-b stops at the first batch: Ollama cannot be reached.
        let new = KnowledgeBase {
            store: Store::open(&old.dir().join("kb.sqlite")).unwrap(),
            ollama: Ollama::new("no-network").unwrap(),
            embedding_model: "model-b".into(),
        };
        assert!(block_on(new.reindex(|_, _| {})).is_err());
        // No embedding came back, so no vector changed and nothing is locked.
        assert_eq!(
            old.store.meta("embedding_model").unwrap().as_deref(),
            Some("model-a")
        );
        let unchanged = page("https://wiki/A", "A", "Some text.");
        assert_eq!(
            block_on(old.ingest(&unchanged)).unwrap(),
            Ingested::Unchanged
        );

        // What reindex writes once the first batch is about to be replaced.
        old.store
            .set_meta("embedding_model", &format!("{REINDEXING}model-b"))
            .unwrap();
        // Setting the old model again must not make the mix look whole.
        let error = block_on(old.search("anything", 3, None)).unwrap_err();
        assert!(error.to_string().contains("interrupted"), "{error}");
        let error = block_on(new.ingest(&page("https://wiki/B", "B", "More text."))).unwrap_err();
        assert!(error.to_string().contains("interrupted"), "{error}");
    }

    #[test]
    fn the_index_state_names_a_mismatch_and_an_interrupted_reindex() {
        assert_eq!(IndexState::of(None, "model-a"), IndexState::Current);
        assert_eq!(
            IndexState::of(Some("model-a"), "model-a"),
            IndexState::Current
        );
        let other = IndexState::of(Some("model-a"), "model-b");
        assert_eq!(
            other,
            IndexState::OtherModel {
                stored: "model-a".into()
            }
        );
        assert!(other.needs_reindex());
        // Part-way stays part-way whichever model settings name now, even
        // the one the reindex was moving to.
        for configured in ["model-a", "model-b"] {
            let state = IndexState::of(Some("reindexing:model-b"), configured);
            assert_eq!(
                state,
                IndexState::Interrupted {
                    target: "model-b".into()
                }
            );
            assert!(state.needs_reindex());
        }

        let kb = TempKb::new("model-b");
        kb.store.set_meta("embedding_model", "model-a").unwrap();
        assert!(kb.index_state().unwrap().needs_reindex());
    }

    #[test]
    fn a_reindex_is_marked_only_when_it_mixes_models() {
        assert!(needs_reindex_marker(Some("model-a"), "model-b"));
        assert!(needs_reindex_marker(None, "model-b"));
        // Same model: vectors stay comparable however far it gets.
        assert!(!needs_reindex_marker(Some("model-a"), "model-a"));
        // Already part-way: the marker stays until a reindex finishes.
        assert!(!needs_reindex_marker(Some("reindexing:model-b"), "model-b"));
        assert!(!needs_reindex_marker(Some("reindexing:model-b"), "model-a"));
    }

    fn reference(uri: &str, title: &str, authority: &str, sections: &[(&str, &str)]) -> Document {
        Document {
            uri: uri.to_string(),
            kind: "wiki".into(),
            title: title.to_string(),
            authority: authority.to_string(),
            sections: sections
                .iter()
                .map(|(heading, text)| Section {
                    heading: heading.to_string(),
                    text: text.to_string(),
                })
                .collect(),
            ..Document::default()
        }
    }

    #[test]
    fn the_passages_of_a_named_page_are_its_own_ranked_by_closeness() {
        let kb = TempKb::new("model-a");
        kb.seed_at(
            &reference(
                "https://wiki/Jinn",
                "Jinn",
                "wiki",
                &[
                    ("Behaviour", "A Jinn is territorial."),
                    ("Speed", "A Jinn is faster when further than 3 m away."),
                    ("Trivia", "Jinn come from folklore."),
                ],
            ),
            &[&[0.5, 0.5], &[0.9, 0.1], &[0.0, 1.0]],
        );
        // Closer to the question than anything on the Jinn page.
        kb.seed_at(
            &reference("https://wiki/Oni", "Oni", "wiki", &[("Speed", "An Oni is fast.")]),
            &[&[1.0, 0.0]],
        );

        let hits = kb.page_passages("jinn", &[1.0, 0.0], 2).unwrap();
        let sections: Vec<&str> = hits.iter().map(|hit| hit.section.as_str()).collect();
        assert_eq!(sections, ["Speed", "Behaviour"]);
        assert!(hits.iter().all(|hit| hit.source.title == "Jinn"));
        assert!(hits[0].score > hits[1].score);
        assert!(kb.page_passages("Banshee", &[1.0, 0.0], 2).unwrap().is_empty());
    }

    #[test]
    fn a_page_of_notes_is_never_a_named_page() {
        let kb = TempKb::new("model-a");
        kb.seed_at(
            &reference("https://video/1", "Jinn", "community", &[("Ghosts", "A Jinn is slow.")]),
            &[&[1.0, 0.0]],
        );
        kb.seed_at(
            &reference("file:///jinn.txt", "Jinn", "user", &[("Jinn", "My own Jinn notes.")]),
            &[&[1.0, 0.0]],
        );
        // Notes stored with the wiki's authority are still notes.
        let mut trusted = reference("https://video/2", "Jinn", "wiki", &[("Ghosts", "A Jinn is slow.")]);
        trusted.kind = crate::ingest::distil::KIND.into();
        kb.seed_at(&trusted, &[&[1.0, 0.0]]);
        assert!(kb.page_passages("Jinn", &[1.0, 0.0], 2).unwrap().is_empty());
        assert!(kb.reference_passages(&[1.0, 0.0], 4, &[]).unwrap().is_empty());
    }

    #[test]
    fn a_vector_of_another_length_finds_no_reference_passage() {
        let kb = TempKb::new("model-a");
        kb.seed_at(
            &reference("https://wiki/Jinn", "Jinn", "wiki", &[("Speed", "A Jinn is fast.")]),
            &[&[1.0, 0.0]],
        );
        for vector in [&[][..], &[1.0, 0.0, 0.0][..], &[f32::NAN, 0.0][..]] {
            assert!(kb.page_passages("Jinn", vector, 2).unwrap().is_empty());
            assert!(kb.reference_passages(vector, 4, &[]).unwrap().is_empty());
        }
        assert_eq!(kb.page_passages("Jinn", &[1.0, 0.0], 2).unwrap().len(), 1);
    }

    #[test]
    fn reference_passages_come_from_the_wiki_and_the_developer_only() {
        let kb = TempKb::new("model-a");
        kb.seed_at(
            &reference("https://video/1", "Notes from a video", "community", &[("Ghosts", "A Jinn is slow.")]),
            &[&[1.0, 0.0]],
        );
        let mut patch = reference(
            "https://steam/1",
            "Update v0.9",
            "official",
            &[("Changes", "The Jinn now drains 25% sanity.")],
        );
        patch.category = Some("updates".into());
        patch.game_version = Some("0.9.0".into());
        kb.seed_at(&patch, &[&[0.9, 0.1]]);
        let wiki = kb.seed_at(
            &reference("https://wiki/Jinn", "Jinn", "wiki", &[("Speed", "A Jinn is fast.")]),
            &[&[0.8, 0.2]],
        );

        let hits = kb.reference_passages(&[1.0, 0.0], 4, &[]).unwrap();
        let titles: Vec<&str> = hits.iter().map(|hit| hit.source.title.as_str()).collect();
        // The patch note is closer and is not pushed below the wiki page.
        assert_eq!(titles, ["Update v0.9", "Jinn"]);

        let chosen: Vec<i64> = hits
            .iter()
            .filter(|hit| hit.source.id == wiki)
            .map(|hit| hit.chunk_id)
            .collect();
        let rest = kb.reference_passages(&[1.0, 0.0], 1, &chosen).unwrap();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].source.title, "Update v0.9");
    }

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
