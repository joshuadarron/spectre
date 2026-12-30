//! Imports a YouTube video's transcript (its captions).
//!
//! YouTube has no public transcript API, so this asks the same player
//! endpoint the mobile app uses for the caption track list. If YouTube
//! refuses, `yt-dlp` is used when it is installed. Either may stop working
//! when YouTube changes things; a saved transcript file can always be added
//! instead with `--url <video address>`.

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::kb::Section;

pub struct Transcript {
    pub video_id: String,
    pub title: String,
    pub channel: Option<String>,
    pub published_at: Option<String>,
    pub sections: Vec<Section>,
}

/// Transcript paragraphs cover about this many seconds each.
const PARAGRAPH_SECS: u64 = 60;

pub fn video_id(address: &str) -> Option<String> {
    let url = url::Url::parse(address).ok()?;
    let host = url
        .host_str()?
        .trim_start_matches("www.")
        .trim_start_matches("m.");
    let id = match host {
        "youtu.be" => url.path_segments()?.next()?.to_string(),
        "youtube.com" | "music.youtube.com" => {
            let mut segments = url.path_segments()?;
            match segments.next()? {
                "watch" => url
                    .query_pairs()
                    .find(|(key, _)| key == "v")?
                    .1
                    .into_owned(),
                "shorts" | "embed" | "live" => segments.next()?.to_string(),
                _ => return None,
            }
        }
        _ => return None,
    };
    (id.len() == 11).then_some(id)
}

pub fn canonical_url(video_id: &str) -> String {
    format!("https://www.youtube.com/watch?v={video_id}")
}

#[derive(Deserialize)]
struct Json3 {
    #[serde(default)]
    events: Vec<Event>,
}

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "tStartMs", default)]
    start_ms: u64,
    #[serde(default)]
    segs: Vec<Seg>,
}

#[derive(Deserialize)]
struct Seg {
    #[serde(default)]
    utf8: String,
}

/// Timed captions as `(start in milliseconds, text)`, from YouTube's JSON
/// caption format.
fn cues_from_json3(captions: &str) -> Result<Vec<(u64, String)>> {
    let parsed: Json3 = serde_json::from_str(captions).context("decoding captions")?;
    Ok(parsed
        .events
        .into_iter()
        .map(|event| {
            (
                event.start_ms,
                event.segs.iter().map(|seg| seg.utf8.as_str()).collect(),
            )
        })
        .collect())
}

/// Timed captions from YouTube's XML caption formats: `<p t="1200">` with
/// milliseconds, or the older `<text start="1.2">` with seconds.
fn cues_from_xml(captions: &str) -> Result<Vec<(u64, String)>> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(captions);
    let mut cues = Vec::new();
    let mut open: Option<(u64, String)> = None;
    loop {
        match reader.read_event().context("decoding captions")? {
            Event::Start(element) if matches!(element.name().as_ref(), b"p" | b"text") => {
                let mut start_ms = 0;
                for attribute in element.attributes().flatten() {
                    let value = attribute.unescape_value()?;
                    match attribute.key.as_ref() {
                        b"t" => start_ms = value.parse().unwrap_or(0),
                        b"start" => {
                            start_ms = (value.parse::<f64>().unwrap_or(0.0) * 1000.0) as u64
                        }
                        _ => {}
                    }
                }
                open = Some((start_ms, String::new()));
            }
            Event::Text(text) => {
                if let Some((_, cue)) = open.as_mut() {
                    cue.push_str(&text.unescape()?);
                }
            }
            Event::End(element) if matches!(element.name().as_ref(), b"p" | b"text") => {
                cues.extend(open.take());
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(cues)
}

/// Groups timed captions into roughly minute-long timestamped sections.
fn sections_from_captions(captions: &str) -> Result<Vec<Section>> {
    let cues = if captions.trim_start().starts_with('{') {
        cues_from_json3(captions)?
    } else {
        cues_from_xml(captions)?
    };
    let mut sections: Vec<Section> = Vec::new();
    let mut bucket = u64::MAX;
    for (start_ms, text) in cues {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            continue;
        }
        let seconds = start_ms / 1000;
        if seconds / PARAGRAPH_SECS != bucket || sections.is_empty() {
            bucket = seconds / PARAGRAPH_SECS;
            let start = bucket * PARAGRAPH_SECS;
            sections.push(Section {
                heading: format!("at {}:{:02}", start / 60, start % 60),
                text: String::new(),
            });
        }
        let section = sections.last_mut().expect("pushed above");
        if !section.text.is_empty() {
            section.text.push(' ');
        }
        section.text.push_str(&text);
    }
    Ok(sections)
}

/// Prefers manually written English captions, then auto-generated English,
/// then whatever exists.
fn pick_track(tracks: &[Value]) -> Option<&Value> {
    let language = |track: &Value| {
        track["languageCode"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    let generated = |track: &Value| track["kind"].as_str() == Some("asr");
    tracks
        .iter()
        .find(|track| language(track).starts_with("en") && !generated(track))
        .or_else(|| {
            tracks
                .iter()
                .find(|track| language(track).starts_with("en"))
        })
        .or_else(|| tracks.first())
}

async fn via_player_api(http: &reqwest::Client, video_id: &str) -> Result<Transcript> {
    let player: Value = http
        .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
        .json(&json!({
            "context": { "client": { "clientName": "ANDROID", "clientVersion": "20.10.38", "hl": "en" } },
            "videoId": video_id,
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let status = player["playabilityStatus"]["status"]
        .as_str()
        .unwrap_or("UNKNOWN");
    let tracks = player["captions"]["playerCaptionsTracklistRenderer"]["captionTracks"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let track = pick_track(&tracks).ok_or_else(|| {
        anyhow!("YouTube listed no captions for this video (playability: {status})")
    })?;
    let base = track["baseUrl"]
        .as_str()
        .context("caption track has no address")?;
    let captions = http
        .get(base)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let sections = sections_from_captions(&captions)?;
    if sections.is_empty() {
        bail!("YouTube returned an empty caption track");
    }
    let details = &player["videoDetails"];
    Ok(Transcript {
        video_id: video_id.to_string(),
        title: details["title"].as_str().unwrap_or(video_id).to_string(),
        channel: details["author"].as_str().map(str::to_string),
        published_at: player["microformat"]["playerMicroformatRenderer"]["publishDate"]
            .as_str()
            .map(str::to_string),
        sections,
    })
}

async fn via_yt_dlp(video_id: &str) -> Result<Transcript> {
    let dir = std::env::temp_dir().join(format!("spectre-yt-{video_id}"));
    tokio::fs::create_dir_all(&dir).await?;
    let output = tokio::process::Command::new("yt-dlp")
        .args([
            "--skip-download",
            "--write-subs",
            "--write-auto-subs",
            "--sub-langs",
            "en.*,en",
            "--sub-format",
            "json3",
            "--no-warnings",
            "--print-json",
            "-o",
        ])
        .arg(dir.join("%(id)s.%(ext)s"))
        .arg(canonical_url(video_id))
        .output()
        .await
        .context("yt-dlp is not installed")?;
    if !output.status.success() {
        bail!(
            "yt-dlp failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let info: Value = serde_json::from_slice(&output.stdout).context("decoding yt-dlp output")?;
    let mut captions = None;
    let mut entries = tokio::fs::read_dir(&dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        if entry.path().extension().and_then(|ext| ext.to_str()) == Some("json3") {
            captions = Some(tokio::fs::read_to_string(entry.path()).await?);
            break;
        }
    }
    let _ = tokio::fs::remove_dir_all(&dir).await;
    let sections = sections_from_captions(&captions.context("yt-dlp found no English captions")?)?;
    // yt-dlp reports the upload date as YYYYMMDD.
    let published_at = info["upload_date"]
        .as_str()
        .filter(|date| date.len() == 8)
        .map(|date| format!("{}-{}-{}", &date[..4], &date[4..6], &date[6..]));
    Ok(Transcript {
        video_id: video_id.to_string(),
        title: info["title"].as_str().unwrap_or(video_id).to_string(),
        channel: info["channel"].as_str().map(str::to_string),
        published_at,
        sections,
    })
}

pub async fn fetch(http: &reqwest::Client, address: &str) -> Result<Transcript> {
    let id =
        video_id(address).with_context(|| format!("'{address}' is not a YouTube video address"))?;
    let direct = match via_player_api(http, &id).await {
        Ok(transcript) => return Ok(transcript),
        Err(err) => err,
    };
    match via_yt_dlp(&id).await {
        Ok(transcript) => Ok(transcript),
        Err(fallback) => bail!(
            "could not get a transcript for {address}. YouTube: {direct:#}. yt-dlp: {fallback:#}. \
             You can save the transcript to a text file and add that with --url {address}."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_video_addresses() {
        for address in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=10s",
            "https://youtu.be/dQw4w9WgXcQ",
            "https://m.youtube.com/shorts/dQw4w9WgXcQ",
        ] {
            assert_eq!(
                video_id(address).as_deref(),
                Some("dQw4w9WgXcQ"),
                "{address}"
            );
        }
        assert_eq!(video_id("https://example.com/watch?v=dQw4w9WgXcQ"), None);
        assert_eq!(video_id("https://www.youtube.com/@channel"), None);
    }

    #[test]
    fn groups_captions_by_minute() {
        let captions = r#"{"events":[
            {"tStartMs":1000,"segs":[{"utf8":"hello "},{"utf8":"there"}]},
            {"tStartMs":30000,"segs":[{"utf8":"\n"}]},
            {"tStartMs":59000,"segs":[{"utf8":"friends"}]},
            {"tStartMs":125000,"segs":[{"utf8":"the deogen is slow"}]}]}"#;
        assert_eq!(
            sections_from_captions(captions).unwrap(),
            vec![
                Section {
                    heading: "at 0:00".into(),
                    text: "hello there friends".into()
                },
                Section {
                    heading: "at 2:00".into(),
                    text: "the deogen is slow".into()
                },
            ]
        );
    }

    #[test]
    fn reads_both_xml_caption_formats() {
        let modern = r#"<?xml version="1.0" encoding="utf-8" ?><timedtext format="3"><body>
            <p t="1200" d="2160">All right, so here we&#39;re</p>
            <p t="61000" d="900"><s>in</s><s t="200"> front</s></p></body></timedtext>"#;
        assert_eq!(
            sections_from_captions(modern).unwrap(),
            vec![
                Section {
                    heading: "at 0:00".into(),
                    text: "All right, so here we're".into()
                },
                Section {
                    heading: "at 1:00".into(),
                    text: "in front".into()
                },
            ]
        );
        let legacy =
            r#"<transcript><text start="65.5" dur="2">cool &amp; calm</text></transcript>"#;
        assert_eq!(
            sections_from_captions(legacy).unwrap(),
            vec![Section {
                heading: "at 1:00".into(),
                text: "cool & calm".into()
            }]
        );
    }
}
