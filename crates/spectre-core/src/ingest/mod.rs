//! Source Manager: importing, updating and removing knowledge sources.

pub mod check;
pub mod distil;
pub mod mutate;
pub mod files;
pub mod html;
pub mod mediawiki;
pub mod steam;
pub mod vet;
pub mod youtube;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::game::{DefaultSource, GameProfile};
use crate::kb::store::{SourceRow, Store};
use crate::kb::{Document, Ingested, KnowledgeBase, Section};

/// Metadata a person can attach when adding a source. Anything left empty is
/// inferred from the source itself.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AddOptions {
    pub title: Option<String>,
    /// official, wiki, community or user.
    pub authority: Option<String>,
    pub category: Option<String>,
    pub game_version: Option<String>,
    pub published_at: Option<String>,
    /// The original address of a local file (a saved transcript's video, say),
    /// stored in place of the file path.
    pub url: Option<String>,
}

pub const AUTHORITIES: &[&str] = &["official", "wiki", "community", "user"];

/// Totals from syncing a collection of sources.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SyncReport {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub duplicates: usize,
    pub empty: usize,
    pub removed: usize,
    /// `(title, reason)` for each source that could not be imported.
    pub failed: Vec<(String, String)>,
}

impl SyncReport {
    pub fn merge(&mut self, other: SyncReport) {
        self.added += other.added;
        self.updated += other.updated;
        self.unchanged += other.unchanged;
        self.duplicates += other.duplicates;
        self.empty += other.empty;
        self.removed += other.removed;
        self.failed.extend(other.failed);
    }

    pub fn summary(&self) -> String {
        format!(
            "{} added, {} updated, {} unchanged, {} duplicate, {} empty, {} removed, {} failed",
            self.added,
            self.updated,
            self.unchanged,
            self.duplicates,
            self.empty,
            self.removed,
            self.failed.len()
        )
    }
}

/// The largest share of a collection's stored sources that one sync may
/// remove because the listing no longer names them. A listing cut short
/// looks the same as a site that deleted most of its pages, and only the
/// second should cost the stored copy.
const MAX_REMOVED_PERCENT: usize = 20;

/// Removes the stored sources of a collection that are gone from it.
///
/// This is the only step of a sync that deletes, so it has preconditions of
/// its own: the listing must name at least one source, and what it leaves
/// out must be a small share of what is stored. When the share is too large
/// nothing is removed and the report says so. Sources the profile excludes
/// by title are removed regardless, since that does not rest on the listing.
pub(crate) fn reconcile(
    store: &Store,
    origin: &str,
    live: &[String],
    exclude_titles: &[String],
    report: &mut SyncReport,
) -> Result<()> {
    if live.is_empty() {
        bail!("{origin} listed nothing, so nothing stored from it was removed");
    }
    let stored = store.sources_by_origin(origin)?;
    let (excluded, kept): (Vec<&SourceRow>, Vec<&SourceRow>) = stored
        .iter()
        .partition(|source| exclude_titles.contains(&source.title));
    let gone: Vec<&SourceRow> = kept
        .into_iter()
        .filter(|source| !live.contains(&source.uri))
        .collect();
    // One source may always go, or a small collection could never shrink.
    let allowed = (stored.len() * MAX_REMOVED_PERCENT / 100).max(1);
    let removable = if gone.len() > allowed {
        report.failed.push((
            origin.to_string(),
            format!(
                "{} of {} stored sources are missing from the listing, which is more than one \
                 sync removes. Nothing was removed. If they really are gone, remove them from \
                 the source list.",
                gone.len(),
                stored.len()
            ),
        ));
        Vec::new()
    } else {
        gone
    };
    for source in excluded.into_iter().chain(removable) {
        store.remove_source(source.id)?;
        report.removed += 1;
    }
    store.prune_skipped(origin, live)?;
    Ok(())
}

pub fn http_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!(
            "SPECTRE/",
            env!("CARGO_PKG_VERSION"),
            " (local knowledge base indexer)"
        ))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .build()?)
}

fn validate(options: &AddOptions, profile: &GameProfile) -> Result<()> {
    if let Some(authority) = &options.authority {
        if !AUTHORITIES.contains(&authority.as_str()) {
            bail!("authority must be one of {}", AUTHORITIES.join(", "));
        }
    }
    if let Some(category) = &options.category {
        if profile.category_name(category).is_none() {
            let known: Vec<&str> = profile.categories.iter().map(|c| c.id.as_str()).collect();
            bail!(
                "unknown category '{category}'. Known categories: {}",
                known.join(", ")
            );
        }
    }
    Ok(())
}

fn file_uri(path: &Path) -> String {
    url::Url::from_file_path(path)
        .map(|url| url.to_string())
        .unwrap_or_else(|_| format!("file:{}", path.display()))
}

fn path_from_uri(uri: &str) -> Option<PathBuf> {
    url::Url::parse(uri)
        .ok()
        .filter(|url| url.scheme() == "file")?
        .to_file_path()
        .ok()
}

/// Fills in a document from extracted content plus the caller's options.
fn document(
    profile: &GameProfile,
    options: &AddOptions,
    uri: String,
    kind: &str,
    found_title: Option<String>,
    default_authority: &str,
    found_published: Option<String>,
    sections: Vec<Section>,
) -> Document {
    let title = options
        .title
        .clone()
        .or(found_title)
        .unwrap_or_else(|| uri.clone());
    Document {
        category: options
            .category
            .clone()
            .or_else(|| profile.categorize(&title, &[])),
        uri,
        kind: kind.to_string(),
        title,
        authority: options
            .authority
            .clone()
            .unwrap_or_else(|| default_authority.to_string()),
        game_version: options.game_version.clone(),
        published_at: options.published_at.clone().or(found_published),
        origin: None,
        revision: None,
        sections,
        facts: Vec::new(),
    }
}

async fn extract_url(
    profile: &GameProfile,
    http: &reqwest::Client,
    address: &str,
    options: &AddOptions,
) -> Result<Document> {
    if youtube::video_id(address).is_some() {
        let transcript = youtube::fetch(http, address).await?;
        let title = match &transcript.channel {
            Some(channel) => format!("{} ({channel})", transcript.title),
            None => transcript.title,
        };
        return Ok(document(
            profile,
            options,
            youtube::canonical_url(&transcript.video_id),
            "youtube",
            Some(title),
            "community",
            transcript.published_at,
            transcript.sections,
        ));
    }
    let response = http
        .get(address)
        .send()
        .await
        .with_context(|| format!("fetching {address}"))?
        .error_for_status()
        .with_context(|| format!("fetching {address}"))?;
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if content_type.contains("application/pdf") {
        let bytes = response.bytes().await?;
        let sections = files::pdf(&bytes, address)?;
        return Ok(document(
            profile,
            options,
            address.to_string(),
            "pdf",
            None,
            "community",
            None,
            sections,
        ));
    }
    if !content_type.is_empty() && !content_type.contains("html") && !content_type.contains("text/")
    {
        bail!("{address} is '{content_type}', which is not a page or document SPECTRE can read");
    }
    let body = response.text().await?;
    let page = html::extract_page(&body);
    if page.sections.is_empty() {
        bail!(
            "{address} has no readable text. Pages that build their content with scripts cannot \
             be read this way; save the page as a file and add that instead."
        );
    }
    Ok(document(
        profile,
        options,
        address.to_string(),
        "web",
        page.title,
        "community",
        page.published_at,
        page.sections,
    ))
}

fn extract_file(profile: &GameProfile, path: &Path, options: &AddOptions) -> Result<Document> {
    let path =
        std::fs::canonicalize(path).with_context(|| format!("{} not found", path.display()))?;
    let extracted = files::extract(&path)?;
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned());
    // A transcript saved from a video is still a video source.
    let is_video = options
        .url
        .as_deref()
        .is_some_and(|url| youtube::video_id(url).is_some());
    let (kind, default_authority) = if is_video {
        ("youtube", "community")
    } else {
        (extracted.kind, "user")
    };
    Ok(document(
        profile,
        options,
        options.url.clone().unwrap_or_else(|| file_uri(&path)),
        kind,
        extracted.title.or(stem),
        default_authority,
        None,
        extracted.sections,
    ))
}

/// Adding a source that is already stored changes only what the caller
/// spelled out: anything left to be inferred keeps its stored value, so a
/// correction made earlier is not undone by adding the source again.
fn keep_stored_metadata(
    kb: &KnowledgeBase,
    options: &AddOptions,
    document: &mut Document,
) -> Result<()> {
    let Some(stored) = kb.store.source_by_uri(&document.uri)? else {
        return Ok(());
    };
    if options.authority.is_none() {
        document.authority = stored.authority;
    }
    if options.category.is_none() && stored.category.is_some() {
        document.category = stored.category;
    }
    if options.game_version.is_none() && stored.game_version.is_some() {
        document.game_version = stored.game_version;
    }
    if options.published_at.is_none() && stored.published_at.is_some() {
        document.published_at = stored.published_at;
    }
    Ok(())
}

/// Adds one source: a web address, a YouTube video, or a local file.
pub async fn add(
    kb: &KnowledgeBase,
    profile: &GameProfile,
    target: &str,
    options: &AddOptions,
) -> Result<(Document, Ingested)> {
    validate(options, profile)?;
    let mut document = if target.starts_with("http://") || target.starts_with("https://") {
        extract_url(profile, &http_client()?, target, options).await?
    } else {
        extract_file(profile, Path::new(target), options)?
    };
    keep_stored_metadata(kb, options, &mut document)?;
    let outcome = kb.ingest(&document).await?;
    Ok((document, outcome))
}

/// Reads one source (a web address, a YouTube video, or a local file)
/// without storing it.
pub async fn read(profile: &GameProfile, target: &str, options: &AddOptions) -> Result<Document> {
    validate(options, profile)?;
    if target.starts_with("http://") || target.starts_with("https://") {
        extract_url(profile, &http_client()?, target, options).await
    } else {
        extract_file(profile, Path::new(target), options)
    }
}

/// Stores a document of notes taken from a source (see [`distil`]).
pub async fn store_notes(
    kb: &KnowledgeBase,
    options: &AddOptions,
    mut document: Document,
) -> Result<(Document, Ingested)> {
    keep_stored_metadata(kb, options, &mut document)?;
    let outcome = kb.ingest(&document).await?;
    Ok((document, outcome))
}

/// The game's own names, as the wiki spells them: the titles of its pages
/// about ghosts, equipment and the like. Patch notes and uncategorised
/// pages are left out, whose titles are not names.
pub fn game_terms(kb: &KnowledgeBase) -> Result<Vec<String>> {
    let mut terms: Vec<String> = kb
        .store
        .list_sources()?
        .into_iter()
        .filter(|source| source.kind == "wiki")
        .filter(|source| {
            source
                .category
                .as_deref()
                .is_some_and(|category| category != "updates")
        })
        .map(|source| source.title)
        .filter(|title| !title.contains('/') && title.split_whitespace().count() <= 4)
        .collect();
    terms.sort();
    terms.dedup();
    Ok(terms)
}

/// Tokens a model on this computer may write for one part of a source. The
/// same room `distil::notes` gives it.
const LOCAL_NOTES_TOKENS: u32 = 900;

/// One source as notes, written by a model on this computer: the advice,
/// strategies and facts in it, in a few plain sentences each, and none of
/// its own wording. For videos and forum threads, whose text is long, loose
/// and not ours to keep. Nothing is stored, and nothing may be: these notes
/// pass the checks in code (see [`vet`]) but are not checked against the
/// wiki. The notes the checks held come back with their reasons.
///
/// `progress` is told how many parts are done out of how many.
pub async fn read_as_notes(
    profile: &GameProfile,
    ollama: &crate::ollama::Ollama,
    model: &str,
    terms: &[String],
    names: &crate::names::Names,
    target: &str,
    options: &AddOptions,
    progress: impl FnMut(usize, usize),
) -> Result<distil::Taken> {
    use crate::ollama::ChatMessage;

    let read = read(profile, target, options).await?;
    distil::notes_with(
        &profile.name,
        terms,
        names,
        read,
        distil::PART_CHARS,
        |system, user| async move {
            let messages = [ChatMessage::system(system), ChatMessage::user(user)];
            Ok(ollama
                .write(model, &messages, LOCAL_NOTES_TOKENS)
                .await?
                .text)
        },
        progress,
    )
    .await
}

/// Adds a note typed by the user.
pub async fn add_note(
    kb: &KnowledgeBase,
    profile: &GameProfile,
    text: &str,
    options: &AddOptions,
) -> Result<(Document, Ingested)> {
    validate(options, profile)?;
    let text = text.trim();
    if text.is_empty() {
        bail!("the note is empty");
    }
    let digest: String = Sha256::digest(text.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    let first_line = text.lines().next().unwrap_or_default();
    let title: String = first_line.chars().take(60).collect();
    let mut document = document(
        profile,
        options,
        format!("note:{digest}"),
        "note",
        Some(title.clone()),
        "user",
        Some(crate::kb::now()),
        vec![Section {
            heading: title,
            text: text.to_string(),
        }],
    );
    keep_stored_metadata(kb, options, &mut document)?;
    let outcome = kb.ingest(&document).await?;
    Ok((document, outcome))
}

/// Re-reads one stored source from where it came from, keeping the metadata
/// it was given when it was added.
pub async fn update(
    kb: &KnowledgeBase,
    profile: &GameProfile,
    source: &SourceRow,
) -> Result<Ingested> {
    let http = http_client()?;
    let keep = AddOptions {
        title: None,
        authority: Some(source.authority.clone()),
        category: source.category.clone(),
        game_version: source.game_version.clone(),
        published_at: source.published_at.clone(),
        url: None,
    };
    match (source.kind.as_str(), source.origin.as_deref()) {
        ("wiki", Some(api)) => {
            let report = mediawiki::sync(
                kb,
                profile,
                &http,
                api,
                &source.authority,
                &[],
                Some(&source.title),
                |_| {},
            )
            .await?;
            if let Some((_, reason)) = report.failed.first() {
                bail!("{reason}");
            }
            Ok(if report.updated > 0 {
                Ingested::Updated { chunks: 0 }
            } else {
                Ingested::Unchanged
            })
        }
        ("steam_news", Some(_)) => {
            bail!("Steam announcements are updated together: run a sync of the default sources")
        }
        ("note", _) => Ok(Ingested::Unchanged),
        // Re-reading would put the original text back in place of the notes
        // taken from it. Notes are taken again by adding the source again.
        (distil::KIND, _) => Ok(Ingested::Unchanged),
        _ if source.uri.starts_with("http") => {
            let document = extract_url(profile, &http, &source.uri, &keep).await?;
            kb.ingest(&document).await
        }
        _ => {
            let path =
                path_from_uri(&source.uri).context("this source has no file path to re-read")?;
            let document = extract_file(profile, &path, &keep)?;
            kb.ingest(&document).await
        }
    }
}

/// Imports or refreshes every source the game profile lists by default.
pub async fn sync_defaults(
    kb: &KnowledgeBase,
    profile: &GameProfile,
    mut progress: impl FnMut(&str) + Send,
) -> Result<SyncReport> {
    let http = http_client()?;
    let mut total = SyncReport::default();
    for source in &profile.sources {
        let report = match source {
            DefaultSource::Mediawiki {
                url,
                authority,
                exclude_titles,
            } => {
                mediawiki::sync(
                    kb,
                    profile,
                    &http,
                    url,
                    authority,
                    exclude_titles,
                    None,
                    &mut progress,
                )
                .await
            }
            DefaultSource::SteamNews {
                appid,
                authority,
                category,
            } => {
                steam::sync(
                    kb,
                    profile,
                    &http,
                    *appid,
                    authority,
                    category.as_deref(),
                    &mut progress,
                )
                .await
            }
        };
        match report {
            Ok(report) => total.merge(report),
            // An unreachable site should not stop the other sources syncing.
            Err(err) => total
                .failed
                .push((format!("{source:?}"), format!("{err:#}"))),
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kb::testing::{page, TempKb};

    const WIKI: &str = "https://wiki.example/api.php";

    fn wiki_with_pages(count: usize) -> (TempKb, Vec<String>) {
        let kb = TempKb::new("model-a");
        let mut uris = Vec::new();
        for index in 0..count {
            let uri = format!("https://wiki.example/wiki/Page_{index}");
            let mut document = page(&uri, &format!("Page {index}"), &format!("Text {index}."));
            document.origin = Some(WIKI.into());
            document.revision = Some("1".into());
            kb.seed(&document);
            uris.push(uri);
        }
        (kb, uris)
    }

    #[test]
    fn adding_a_stored_source_again_keeps_the_metadata_it_was_given() {
        let profile =
            GameProfile::parse(include_str!("../../../../games/phasmophobia.toml")).unwrap();
        let kb = TempKb::new("model-a");
        let path = kb.dir().join("notes.txt");
        std::fs::write(&path, "Demons can hunt early.").unwrap();
        let target = path.to_string_lossy().into_owned();

        // Added once with corrections.
        let mut first = extract_file(&profile, &path, &AddOptions::default()).unwrap();
        first.authority = "official".into();
        first.category = Some("ghosts".into());
        first.game_version = Some("0.9.0".into());
        kb.seed(&first);

        let run = |options: AddOptions| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(add(&kb, &profile, &target, &options))
                .unwrap()
                .1
        };
        assert_eq!(run(AddOptions::default()), Ingested::Unchanged);
        let stored = kb.store.source_by_uri(&first.uri).unwrap().unwrap();
        assert_eq!(stored.authority, "official");
        assert_eq!(stored.category.as_deref(), Some("ghosts"));
        assert_eq!(stored.game_version.as_deref(), Some("0.9.0"));

        // Only the field that was spelled out changes.
        let outcome = run(AddOptions {
            authority: Some("community".into()),
            ..AddOptions::default()
        });
        assert_eq!(outcome, Ingested::Updated { chunks: 0 });
        let stored = kb.store.source_by_uri(&first.uri).unwrap().unwrap();
        assert_eq!(stored.authority, "community");
        assert_eq!(stored.category.as_deref(), Some("ghosts"));
        assert_eq!(stored.game_version.as_deref(), Some("0.9.0"));
    }

    #[test]
    fn an_empty_listing_removes_nothing() {
        let (kb, _) = wiki_with_pages(6);
        let mut report = SyncReport::default();
        let outcome = reconcile(&kb.store, WIKI, &[], &[], &mut report);
        assert!(outcome.is_err());
        assert_eq!(report.removed, 0);
        assert_eq!(kb.store.sources_by_origin(WIKI).unwrap().len(), 6);
    }

    #[test]
    fn a_listing_cut_short_removes_nothing_and_is_reported() {
        let (kb, uris) = wiki_with_pages(10);
        let mut report = SyncReport::default();
        // Only the first batch arrived: seven of ten pages look deleted.
        reconcile(&kb.store, WIKI, &uris[..3], &[], &mut report).unwrap();
        assert_eq!(report.removed, 0);
        assert_eq!(report.failed.len(), 1);
        assert!(
            report.failed[0].1.contains("7 of 10"),
            "{}",
            report.failed[0].1
        );
        assert_eq!(kb.store.sources_by_origin(WIKI).unwrap().len(), 10);
    }

    #[test]
    fn a_few_deleted_pages_and_excluded_titles_are_removed() {
        let (kb, uris) = wiki_with_pages(10);
        let mut report = SyncReport::default();
        // Two pages deleted upstream (the cap for ten), one excluded by the profile.
        reconcile(
            &kb.store,
            WIKI,
            &uris[..8],
            &["Page 0".to_string()],
            &mut report,
        )
        .unwrap();
        assert_eq!(report.removed, 3);
        assert!(report.failed.is_empty());
        let left: Vec<String> = kb
            .store
            .sources_by_origin(WIKI)
            .unwrap()
            .into_iter()
            .map(|source| source.title)
            .collect();
        assert_eq!(left.len(), 7);
        assert!(!left.contains(&"Page 0".to_string()));
        assert!(!left.contains(&"Page 9".to_string()));
    }

    #[test]
    fn another_collection_is_left_alone() {
        let (kb, uris) = wiki_with_pages(3);
        let mut other = page("https://steam.example/1", "Patch", "Notes.");
        other.origin = Some("steam-news:1".into());
        kb.seed(&other);
        let mut report = SyncReport::default();
        reconcile(&kb.store, WIKI, &uris[..2], &[], &mut report).unwrap();
        assert_eq!(report.removed, 1);
        assert_eq!(kb.store.sources_by_origin("steam-news:1").unwrap().len(), 1);
    }
}
