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
        match body.get("continue").and_then(Value::as_object) {
            Some(next) => {
                continuation = next
                    .iter()
                    .map(|(key, value)| {
                        let value = value
                            .as_str()
                            .map(str::to_string)
                            .unwrap_or(value.to_string());
                        (key.clone(), value)
                    })
                    .collect();
            }
            None => break,
        }
    }
    Ok(pages.into_values().collect())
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
/// pages that no longer exist are removed.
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

    for (index, page) in wanted.iter().enumerate() {
        let uri = page_address(api, page);
        let revision = page.lastrevid.map(|id| id.to_string());
        if let Some(stored) = kb.store.source_by_uri(&uri)? {
            if revision.is_some() && stored.revision == revision {
                kb.store.touch(stored.id, &crate::kb::now())?;
                report.unchanged += 1;
                continue;
            }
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
        for stored in kb.store.sources_by_origin(api)? {
            let excluded = exclude_titles.contains(&stored.title);
            if excluded || !live.contains(&stored.uri) {
                kb.store.remove_source(stored.id)?;
                report.removed += 1;
            }
        }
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
