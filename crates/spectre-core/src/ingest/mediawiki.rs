//! Imports a whole MediaWiki site (Fandom wikis included) through its API.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use super::{html, SyncReport};
use crate::game::GameProfile;
use crate::kb::{Document, Fact, Ingested, KnowledgeBase};

/// Fact kind for "this entity shows these traits" (ghost → evidence).
pub const ENTITY_TRAITS: &str = "entity_traits";

/// Pause between page downloads, to stay polite to the wiki.
const REQUEST_GAP: Duration = Duration::from_millis(100);

#[derive(Debug, Deserialize)]
struct PageInfo {
    pageid: u64,
    title: String,
    fullurl: Option<String>,
    lastrevid: Option<u64>,
    #[serde(default)]
    revisions: Vec<Revision>,
}

#[derive(Debug, Deserialize)]
struct Revision {
    timestamp: String,
}

/// Lists every article with its address, latest revision id and edit time.
async fn list_pages(http: &reqwest::Client, api: &str) -> Result<Vec<PageInfo>> {
    let mut pages: BTreeMap<u64, PageInfo> = BTreeMap::new();
    let mut continuation: Vec<(String, String)> = Vec::new();
    loop {
        let mut request = http.get(api).query(&[
            ("action", "query"),
            ("format", "json"),
            ("formatversion", "2"),
            ("generator", "allpages"),
            ("gapnamespace", "0"),
            ("gapfilterredir", "nonredirects"),
            ("gaplimit", "50"),
            ("prop", "info|revisions"),
            ("inprop", "url"),
            ("rvprop", "timestamp"),
        ]);
        if !continuation.is_empty() {
            request = request.query(&continuation);
        }
        let body: Value = request.send().await?.error_for_status()?.json().await?;
        if let Some(error) = body.get("error") {
            bail!("wiki API error: {error}");
        }
        if let Some(batch) = body.pointer("/query/pages") {
            for page in serde_json::from_value::<Vec<PageInfo>>(batch.clone())? {
                // A page can arrive in pieces across continuations; keep
                // whichever piece carries the revision.
                match pages.get_mut(&page.pageid) {
                    Some(existing) if existing.revisions.is_empty() => *existing = page,
                    Some(_) => {}
                    None => {
                        pages.insert(page.pageid, page);
                    }
                }
            }
        }
        match continuation_of(&body) {
            Some(next) => continuation = next,
            None => break,
        }
    }
    // A wiki with no articles is not worth importing, and an answer that
    // merely lacks its pages must not pass for one.
    if pages.is_empty() {
        bail!("the wiki listed no pages");
    }
    Ok(pages.into_values().collect())
}

/// The parameters that fetch the next batch, when the API says there is one.
fn continuation_of(body: &Value) -> Option<Vec<(String, String)>> {
    let next = body.get("continue").and_then(Value::as_object)?;
    Some(
        next.iter()
            .map(|(key, value)| {
                let value = value
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or(value.to_string());
                (key.clone(), value)
            })
            .collect(),
    )
}

/// Titles of the articles in one category: the wiki's own list of which
/// entities exist, independent of whether each page could be read.
async fn list_category(http: &reqwest::Client, api: &str, category: &str) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Member {
        title: String,
    }
    let category = format!("Category:{category}");
    let mut titles = Vec::new();
    let mut continuation: Vec<(String, String)> = Vec::new();
    loop {
        let mut request = http.get(api).query(&[
            ("action", "query"),
            ("format", "json"),
            ("formatversion", "2"),
            ("list", "categorymembers"),
            ("cmtitle", category.as_str()),
            ("cmnamespace", "0"),
            ("cmlimit", "500"),
        ]);
        if !continuation.is_empty() {
            request = request.query(&continuation);
        }
        let body: Value = request.send().await?.error_for_status()?.json().await?;
        if let Some(error) = body.get("error") {
            bail!("wiki API error: {error}");
        }
        if let Some(batch) = body.pointer("/query/categorymembers") {
            titles.extend(
                serde_json::from_value::<Vec<Member>>(batch.clone())?
                    .into_iter()
                    .map(|member| member.title),
            );
        }
        match continuation_of(&body) {
            Some(next) => continuation = next,
            None => break,
        }
    }
    Ok(titles)
}

/// Records which entities the wiki lists, so the identification table can be
/// checked against it (see [`crate::kb::store::Store::entity_completeness`]).
/// A listing that fails or comes back empty leaves the earlier record alone.
async fn record_entities(
    kb: &KnowledgeBase,
    profile: &GameProfile,
    http: &reqwest::Client,
    api: &str,
    exclude_titles: &[String],
    report: &mut SyncReport,
) -> Result<()> {
    let Some(identification) = &profile.identification else {
        return Ok(());
    };
    let category = &identification.entity_wiki_category;
    let problem = match list_category(http, api, category).await {
        Ok(titles) => {
            let entities: Vec<String> = titles
                .into_iter()
                .filter(|title| !exclude_titles.contains(title))
                .collect();
            if !entities.is_empty() {
                return kb.store.set_listed_entities(
                    api,
                    ENTITY_TRAITS,
                    &entities,
                    &crate::kb::now(),
                );
            }
            "the wiki listed no pages in it".to_string()
        }
        Err(err) => format!("{err:#}"),
    };
    report
        .failed
        .push((format!("Category:{category}"), problem));
    Ok(())
}

/// What an earlier sync settled for a page at this revision, if anything:
/// the page is stored at it, or was read at it and not stored. Either way
/// it need not be downloaded again until it is edited.
fn settled(kb: &KnowledgeBase, uri: &str, revision: Option<&str>) -> Result<Option<Ingested>> {
    let Some(revision) = revision else {
        return Ok(None);
    };
    if let Some(stored) = kb.store.source_by_uri(uri)? {
        if stored.revision.as_deref() == Some(revision) {
            kb.store.touch(stored.id, &crate::kb::now())?;
            return Ok(Some(Ingested::Unchanged));
        }
    }
    let Some(skipped) = kb.store.skipped(uri)?.filter(|s| s.revision == revision) else {
        return Ok(None);
    };
    Ok(match (skipped.outcome.as_str(), skipped.twin) {
        ("empty", _) => Some(Ingested::Empty),
        // Only while the other copy is stored exactly as it was then. Once
        // it is gone or edited, this page may be the one to keep, so it is
        // read again.
        ("duplicate", Some(twin)) => kb
            .store
            .source_by_uri(&twin)?
            .filter(|source| Some(&source.content_hash) == skipped.twin_hash.as_ref())
            .map(|source| Ingested::Duplicate { of: source.uri }),
        _ => None,
    })
}

struct Rendered {
    html: String,
    categories: Vec<String>,
}

async fn render_page(http: &reqwest::Client, api: &str, pageid: u64) -> Result<Rendered> {
    #[derive(Deserialize)]
    struct Body {
        parse: Option<Parse>,
        error: Option<Value>,
    }
    #[derive(Deserialize)]
    struct Parse {
        text: String,
        #[serde(default)]
        categories: Vec<Category>,
    }
    #[derive(Deserialize)]
    struct Category {
        category: String,
        #[serde(default)]
        hidden: bool,
    }
    let pageid = pageid.to_string();
    let body: Body = http
        .get(api)
        .query(&[
            ("action", "parse"),
            ("format", "json"),
            ("formatversion", "2"),
            ("pageid", pageid.as_str()),
            ("prop", "text|categories"),
            ("disableeditsection", "1"),
            ("disabletoc", "1"),
        ])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let parse = match (body.parse, body.error) {
        (Some(parse), _) => parse,
        (None, Some(error)) => bail!("wiki API error: {error}"),
        (None, None) => bail!("wiki API returned neither a page nor an error"),
    };
    Ok(Rendered {
        html: parse.text,
        categories: parse
            .categories
            .into_iter()
            .filter(|category| !category.hidden)
            .map(|category| category.category.replace('_', " "))
            .collect(),
    })
}

/// A page titled like a version number ("0.9.0.1") is that version's notes.
fn version_from_title(title: &str) -> Option<String> {
    let pattern = Regex::new(r"^\d+(\.\d+)+$").expect("valid pattern");
    pattern.is_match(title).then(|| title.to_string())
}

/// Reads an entity's traits off its page, mapped onto the profile's trait
/// names where they match ("D.O.T.S. Projector (Evidence)" → "D.O.T.S. Projector").
fn entity_traits(profile: &GameProfile, title: &str, rendered: &Rendered) -> Vec<Fact> {
    let Some(identification) = &profile.identification else {
        return Vec::new();
    };
    let is_entity = rendered
        .categories
        .iter()
        .any(|category| category.eq_ignore_ascii_case(&identification.entity_wiki_category));
    if !is_entity {
        return Vec::new();
    }
    let traits: Vec<String> = html::link_titles(&rendered.html, &identification.trait_selector)
        .into_iter()
        .map(|linked| {
            let bare = linked
                .split(" (")
                .next()
                .unwrap_or(&linked)
                .trim()
                .to_lowercase();
            identification
                .traits
                .iter()
                .find(|known| {
                    known.name.to_lowercase() == bare || known.aliases.iter().any(|a| *a == bare)
                })
                .map(|known| known.name.clone())
                .unwrap_or(linked)
        })
        .collect();
    if traits.is_empty() {
        return Vec::new();
    }
    vec![Fact {
        kind: ENTITY_TRAITS.to_string(),
        subject: title.to_string(),
        value: serde_json::to_string(&traits).expect("strings serialise"),
    }]
}

fn page_address(api: &str, page: &PageInfo) -> String {
    page.fullurl
        .clone()
        .unwrap_or_else(|| format!("{api}?curid={}", page.pageid))
}

/// Brings the stored copy of a wiki in line with the live one: new and edited
/// pages are (re)ingested, untouched pages are skipped by revision id, and
/// pages that no longer exist are removed, within the limits of
/// [`super::reconcile`].
pub async fn sync(
    kb: &KnowledgeBase,
    profile: &GameProfile,
    http: &reqwest::Client,
    api: &str,
    authority: &str,
    exclude_titles: &[String],
    only_title: Option<&str>,
    mut progress: impl FnMut(&str) + Send,
) -> Result<SyncReport> {
    let mut report = SyncReport::default();
    progress(&format!("Listing pages of {api}"));
    let pages = list_pages(http, api)
        .await
        .with_context(|| format!("listing pages of {api}"))?;
    let wanted: Vec<&PageInfo> = pages
        .iter()
        .filter(|page| !exclude_titles.contains(&page.title))
        .filter(|page| only_title.is_none_or(|title| title == page.title))
        .collect();
    let total = wanted.len();
    if only_title.is_none() {
        // Before any page is read, so an import that stops part-way still
        // knows what it was meant to hold.
        record_entities(kb, profile, http, api, exclude_titles, &mut report).await?;
    }

    for (index, page) in wanted.iter().enumerate() {
        let uri = page_address(api, page);
        let revision = page.lastrevid.map(|id| id.to_string());
        if let Some(outcome) = settled(kb, &uri, revision.as_deref())? {
            report.count(&outcome);
            continue;
        }
        progress(&format!("[{}/{total}] {}", index + 1, page.title));
        let outcome = async {
            let rendered = render_page(http, api, page.pageid).await?;
            let game_version = version_from_title(&page.title);
            let document = Document {
                uri: uri.clone(),
                kind: "wiki".into(),
                title: page.title.clone(),
                authority: authority.to_string(),
                category: profile.categorize(&page.title, &rendered.categories),
                game_version,
                // The wiki only knows when a page was last edited, so that
                // is what "published" means for wiki sources.
                published_at: page.revisions.first().map(|rev| rev.timestamp.clone()),
                origin: Some(api.to_string()),
                revision: revision.clone(),
                sections: html::fragment_sections(&rendered.html, &page.title),
                facts: entity_traits(profile, &page.title, &rendered),
            };
            kb.ingest(&document).await
        }
        .await;
        match outcome {
            Ok(outcome) => report.count(&outcome),
            // One bad page should not abandon the other three hundred.
            Err(err) => report.failed.push((page.title.clone(), format!("{err:#}"))),
        }
        tokio::time::sleep(REQUEST_GAP).await;
    }

    if only_title.is_none() {
        let live: Vec<String> = pages.iter().map(|page| page_address(api, page)).collect();
        super::reconcile(&kb.store, api, &live, exclude_titles, &mut report)?;
    }
    Ok(report)
}

impl SyncReport {
    pub(super) fn count(&mut self, outcome: &Ingested) {
        match outcome {
            Ingested::Added { .. } => self.added += 1,
            Ingested::Updated { .. } => self.updated += 1,
            Ingested::Unchanged => self.unchanged += 1,
            Ingested::Duplicate { .. } => self.duplicates += 1,
            Ingested::Empty => self.empty += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kb::testing::{page, TempKb};

    const WIKI: &str = "https://wiki.example/api.php";

    fn wiki_page(title: &str, text: &str, revision: &str) -> Document {
        let mut document = page(&format!("https://wiki.example/wiki/{title}"), title, text);
        document.origin = Some(WIKI.into());
        document.revision = Some(revision.into());
        document
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn a_page_is_read_again_only_when_its_revision_changes() {
        let kb = TempKb::new("model-a");
        let stored = wiki_page("Wraith", "A Wraith leaves no footprints.", "1");
        kb.seed(&stored);
        assert_eq!(
            settled(&kb, &stored.uri, Some("1")).unwrap(),
            Some(Ingested::Unchanged)
        );
        assert_eq!(settled(&kb, &stored.uri, Some("2")).unwrap(), None);
        assert_eq!(settled(&kb, &stored.uri, None).unwrap(), None);

        // The edit left the extracted text as it was. Ingest keeps the new
        // revision, so the sync after this one does not download the page.
        let mut edited = stored.clone();
        edited.revision = Some("2".into());
        block_on(kb.ingest(&edited)).unwrap();
        assert_eq!(
            settled(&kb, &stored.uri, Some("2")).unwrap(),
            Some(Ingested::Unchanged)
        );
    }

    #[test]
    fn empty_and_duplicate_pages_are_not_read_again_at_the_same_revision() {
        let kb = TempKb::new("model-a");
        let original = wiki_page("Original", "The same words.", "1");
        kb.seed(&original);
        let copy = wiki_page("Copy", "The same words.", "4");
        let blank = wiki_page("Blank", "", "9");
        block_on(kb.ingest(&copy)).unwrap();
        block_on(kb.ingest(&blank)).unwrap();

        assert_eq!(
            settled(&kb, &copy.uri, Some("4")).unwrap(),
            Some(Ingested::Duplicate {
                of: original.uri.clone()
            })
        );
        assert_eq!(
            settled(&kb, &blank.uri, Some("9")).unwrap(),
            Some(Ingested::Empty)
        );
        assert_eq!(settled(&kb, &blank.uri, Some("10")).unwrap(), None);

        // The original is edited and no longer says the same thing: the copy
        // has to be read again although its own revision has not moved.
        kb.seed(&wiki_page("Original", "Different words now.", "2"));
        assert_eq!(settled(&kb, &copy.uri, Some("4")).unwrap(), None);
    }

    #[test]
    fn a_duplicate_is_read_again_once_its_twin_is_removed() {
        let kb = TempKb::new("model-a");
        let original = wiki_page("Original", "The same words.", "1");
        let original_id = kb.seed(&original);
        let copy = wiki_page("Copy", "The same words.", "4");
        block_on(kb.ingest(&copy)).unwrap();
        assert!(settled(&kb, &copy.uri, Some("4")).unwrap().is_some());

        kb.store.remove_source(original_id).unwrap();
        assert_eq!(settled(&kb, &copy.uri, Some("4")).unwrap(), None);
    }

    #[test]
    fn listed_entities_are_set_against_stored_facts() {
        let kb = TempKb::new("model-a");
        assert!(!kb
            .store
            .entity_completeness(ENTITY_TRAITS)
            .unwrap()
            .is_complete());

        let mut wraith = wiki_page("Wraith", "A Wraith leaves no footprints.", "1");
        wraith.facts = vec![Fact {
            kind: ENTITY_TRAITS.into(),
            subject: "Wraith".into(),
            value: r#"["EMF Level 5"]"#.into(),
        }];
        kb.seed(&wraith);
        // Imported, but its infobox gave no evidence.
        kb.seed(&wiki_page("Shade", "A Shade is shy.", "1"));
        let listed = ["Onryo", "Shade", "Wraith"].map(String::from);
        kb.store
            .set_listed_entities(WIKI, ENTITY_TRAITS, &listed, "2026-01-01T00:00:00Z")
            .unwrap();

        let completeness = kb.store.entity_completeness(ENTITY_TRAITS).unwrap();
        assert_eq!(completeness.listed, listed);
        assert_eq!(completeness.stored, ["Wraith"]);
        assert_eq!(completeness.without_facts, ["Shade"]);
        assert_eq!(completeness.not_imported, ["Onryo"]);
        assert_eq!(completeness.missing(), ["Onryo", "Shade"]);
        assert!(!completeness.is_complete());

        // A later sync lists only what is stored.
        kb.store
            .set_listed_entities(
                WIKI,
                ENTITY_TRAITS,
                &["Wraith".to_string()],
                "2026-01-02T00:00:00Z",
            )
            .unwrap();
        let completeness = kb.store.entity_completeness(ENTITY_TRAITS).unwrap();
        assert!(completeness.is_complete());
        assert_eq!(
            completeness.listed_at.as_deref(),
            Some("2026-01-02T00:00:00Z")
        );
    }
}
