//! Imports a game's official Steam announcements: the developer's own patch
//! notes, which is the most authoritative source there is for what changed.

use anyhow::{Context, Result};
use regex::Regex;
use serde::Deserialize;

use super::{html, SyncReport};
use crate::game::GameProfile;
use crate::kb::{Document, KnowledgeBase, Section};

#[derive(Deserialize)]
struct Response {
    appnews: AppNews,
}

#[derive(Deserialize)]
struct AppNews {
    newsitems: Vec<NewsItem>,
}

#[derive(Deserialize)]
struct NewsItem {
    title: String,
    url: String,
    contents: String,
    date: i64,
}

pub fn origin(appid: u32) -> String {
    format!("steam-news:{appid}")
}

/// Steam posts are BBCode, sometimes with HTML mixed in.
fn plain_text(contents: &str) -> String {
    let patterns = [
        (r"\{STEAM_CLAN_IMAGE\}\S*", ""),
        (r"(?i)\[img\].*?\[/img\]", ""),
        (r"(?i)\[previewyoutube[^\]]*\]\[/previewyoutube\]", ""),
        (r"(?i)\[\*\]", "\n- "),
        (
            r"(?i)\[/?(h\d|p|list|olist|ul|ol|quote|code|table|tr)[^\]]*\]",
            "\n",
        ),
        (r"(?i)\[url=[^\]]*\]|\[/url\]", ""),
        (r"\[/?[a-zA-Z][^\]]*\]", ""),
    ];
    let mut text = contents.replace("\\[", "[");
    for (pattern, replacement) in patterns {
        text = Regex::new(pattern)
            .expect("valid pattern")
            .replace_all(&text, replacement)
            .into_owned();
    }
    if text.contains("</") {
        text = html::fragment_sections(&text, "")
            .into_iter()
            .map(|section| section.text)
            .collect::<Vec<_>>()
            .join("\n");
    }
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != "-")
        .collect::<Vec<_>>()
        .join("\n")
}

fn version_in(title: &str) -> Option<String> {
    Regex::new(r"\bv?(\d+\.\d+(?:\.\d+)*)\b")
        .expect("valid pattern")
        .captures(title)
        .map(|captures| captures[1].to_string())
}

pub async fn sync(
    kb: &KnowledgeBase,
    profile: &GameProfile,
    http: &reqwest::Client,
    appid: u32,
    authority: &str,
    category: Option<&str>,
    mut progress: impl FnMut(&str) + Send,
) -> Result<SyncReport> {
    progress(&format!("Fetching Steam announcements for app {appid}"));
    let response: Response = http
        .get("https://api.steampowered.com/ISteamNews/GetNewsForApp/v2/")
        .query(&[
            ("appid", appid.to_string().as_str()),
            ("count", "100"),
            ("maxlength", "0"),
            ("format", "json"),
            // Only the developer's own posts, not press coverage.
            ("feeds", "steam_community_announcements"),
        ])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await
        .context("decoding Steam news")?;

    let mut report = SyncReport::default();
    for item in response.appnews.newsitems {
        let published = chrono::DateTime::from_timestamp(item.date, 0)
            .map(|date| date.format("%Y-%m-%dT%H:%M:%SZ").to_string());
        let document = Document {
            uri: item.url,
            kind: "steam_news".into(),
            title: item.title.clone(),
            authority: authority.to_string(),
            category: category
                .map(str::to_string)
                .or_else(|| profile.categorize(&item.title, &[])),
            game_version: version_in(&item.title),
            published_at: published,
            origin: Some(origin(appid)),
            revision: None,
            sections: vec![Section {
                heading: item.title.clone(),
                text: plain_text(&item.contents),
            }],
            facts: Vec::new(),
        };
        match kb.ingest(&document).await {
            Ok(outcome) => report.count(&outcome),
            Err(err) => report.failed.push((item.title, format!("{err:#}"))),
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_bbcode_keeping_list_structure() {
        let text = plain_text(
            "[h2]Fixes[/h2][list][*]Fixed [b]doors[/b][*]Fixed [url=https://x.y]lights[/url][/list]{STEAM_CLAN_IMAGE}/1/a.png",
        );
        assert_eq!(text, "Fixes\n- Fixed doors\n- Fixed lights");
    }

    #[test]
    fn finds_versions_in_titles() {
        assert_eq!(
            version_in("Phasmophobia | Hotfix v0.13.1.2").as_deref(),
            Some("0.13.1.2")
        );
        assert_eq!(version_in("Happy Halloween 2025"), None);
    }
}
