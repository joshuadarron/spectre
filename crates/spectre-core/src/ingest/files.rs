//! Text extraction from local documents.

use std::io::Read;
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use calamine::Reader as _;
use quick_xml::events::Event;

use crate::kb::Section;

pub struct Extracted {
    pub kind: &'static str,
    /// A title found inside the document, when it has one.
    pub title: Option<String>,
    pub sections: Vec<Section>,
}

/// Source kind for a file extension, or `None` when the type is unsupported.
pub fn kind_for(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "pdf" => "pdf",
        "docx" => "docx",
        "md" | "markdown" => "markdown",
        "txt" | "text" | "log" | "srt" | "vtt" => "text",
        "csv" | "tsv" => "csv",
        "xlsx" | "xlsm" | "xls" | "ods" => "spreadsheet",
        "html" | "htm" => "web",
        _ => return None,
    })
}

pub fn extract(path: &Path) -> Result<Extracted> {
    let kind = kind_for(path).with_context(|| {
        format!(
            "{} is not a supported file type (pdf, docx, md, txt, csv, tsv, xlsx, xls, ods, html)",
            path.display()
        )
    })?;
    let name = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Document".to_string());
    let read_text =
        || std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()));
    let (title, sections) = match kind {
        "pdf" => (None, pdf(&std::fs::read(path)?, &name)?),
        "docx" => (None, docx(path, &name)?),
        "markdown" => markdown(&read_text()?, &name),
        "text" => (
            None,
            vec![Section {
                heading: name.clone(),
                text: read_text()?,
            }],
        ),
        "csv" => (None, delimited(path, &name)?),
        "spreadsheet" => (None, spreadsheet(path)?),
        "web" => {
            let page = super::html::extract_page(&read_text()?);
            (page.title, page.sections)
        }
        other => bail!("no extractor for kind '{other}'"),
    };
    Ok(Extracted {
        kind,
        title,
        sections,
    })
}

/// PDF text. The extractor panics on some malformed files, so a panic is
/// turned into an ordinary error rather than taking the app down.
pub fn pdf(bytes: &[u8], name: &str) -> Result<Vec<Section>> {
    let text = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(bytes))
        .map_err(|_| anyhow!("the PDF reader crashed on {name}; the file may be malformed"))?
        .with_context(|| format!("reading PDF {name}"))?;
    if text.trim().is_empty() {
        bail!("{name} has no extractable text (it may be a scan)");
    }
    Ok(vec![Section {
        heading: name.to_string(),
        text,
    }])
}

/// Word text, split into sections at heading-styled paragraphs.
fn docx(path: &Path, name: &str) -> Result<Vec<Section>> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut archive = zip::ZipArchive::new(file).context("not a valid .docx file")?;
    let mut xml = String::new();
    archive
        .by_name("word/document.xml")
        .context(".docx has no document body")?
        .read_to_string(&mut xml)?;

    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut sections: Vec<Section> = Vec::new();
    let mut heading = name.to_string();
    let mut lines: Vec<String> = Vec::new();
    let mut paragraph = String::new();
    let mut is_heading = false;
    let mut in_text = false;
    loop {
        match reader.read_event().context("reading .docx XML")? {
            Event::Start(element) if element.name().as_ref() == b"w:t" => in_text = true,
            Event::End(element) if element.name().as_ref() == b"w:t" => in_text = false,
            Event::Text(text) if in_text => paragraph.push_str(&text.unescape()?),
            Event::Empty(element) => match element.name().as_ref() {
                b"w:pStyle" => {
                    for attribute in element.attributes().flatten() {
                        if attribute.key.as_ref() == b"w:val" {
                            let style = attribute.unescape_value()?.to_lowercase();
                            is_heading = style.starts_with("heading") || style == "title";
                        }
                    }
                }
                b"w:tab" | b"w:br" => paragraph.push(' '),
                _ => {}
            },
            Event::End(element) if element.name().as_ref() == b"w:p" => {
                let text = std::mem::take(&mut paragraph).trim().to_string();
                if is_heading && !text.is_empty() {
                    if !lines.is_empty() {
                        sections.push(Section {
                            heading: heading.clone(),
                            text: lines.join("\n"),
                        });
                        lines.clear();
                    }
                    heading = text;
                } else if !text.is_empty() {
                    lines.push(text);
                }
                is_heading = false;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !lines.is_empty() {
        sections.push(Section {
            heading,
            text: lines.join("\n"),
        });
    }
    Ok(sections)
}

/// Markdown split at headings. The first top-level heading is the title.
pub fn markdown(text: &str, name: &str) -> (Option<String>, Vec<Section>) {
    let mut title = None;
    let mut sections: Vec<Section> = Vec::new();
    let mut open: Vec<(usize, String)> = Vec::new();
    let mut lines: Vec<&str> = Vec::new();
    let mut in_code = false;
    let path = |open: &[(usize, String)]| {
        if open.is_empty() {
            name.to_string()
        } else {
            open.iter()
                .map(|(_, text)| text.as_str())
                .collect::<Vec<_>>()
                .join(" > ")
        }
    };
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
        }
        let level = line.chars().take_while(|c| *c == '#').count();
        let is_heading = !in_code && (1..=6).contains(&level) && line[level..].starts_with(' ');
        if !is_heading {
            lines.push(line);
            continue;
        }
        if lines.iter().any(|line| !line.trim().is_empty()) {
            sections.push(Section {
                heading: path(&open),
                text: lines.join("\n"),
            });
        }
        lines.clear();
        let heading = line[level..]
            .trim()
            .trim_end_matches('#')
            .trim()
            .to_string();
        if level == 1 && title.is_none() {
            title = Some(heading.clone());
        }
        while open
            .last()
            .is_some_and(|(open_level, _)| *open_level >= level)
        {
            open.pop();
        }
        open.push((level, heading));
    }
    if lines.iter().any(|line| !line.trim().is_empty()) {
        sections.push(Section {
            heading: path(&open),
            text: lines.join("\n"),
        });
    }
    (title, sections)
}

/// One labelled line per row: `Header: value | Header: value`.
fn labelled_rows(headers: &[String], rows: impl Iterator<Item = Vec<String>>) -> String {
    rows.map(|row| {
        row.iter()
            .enumerate()
            .filter(|(_, cell)| !cell.trim().is_empty())
            .map(
                |(index, cell)| match headers.get(index).filter(|h| !h.trim().is_empty()) {
                    Some(header) => format!("{}: {}", header.trim(), cell.trim()),
                    None => cell.trim().to_string(),
                },
            )
            .collect::<Vec<_>>()
            .join(" | ")
    })
    .filter(|line| !line.is_empty())
    .collect::<Vec<_>>()
    .join("\n")
}

fn delimited(path: &Path, name: &str) -> Result<Vec<Section>> {
    let is_tsv = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tsv"));
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(if is_tsv { b'\t' } else { b',' })
        .flexible(true)
        .from_path(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let headers: Vec<String> = reader.headers()?.iter().map(str::to_string).collect();
    let mut rows = Vec::new();
    for record in reader.records() {
        rows.push(record?.iter().map(str::to_string).collect::<Vec<_>>());
    }
    Ok(vec![Section {
        heading: name.to_string(),
        text: labelled_rows(&headers, rows.into_iter()),
    }])
}

/// Each worksheet is a section; its first row is taken as the header row.
fn spreadsheet(path: &Path) -> Result<Vec<Section>> {
    let mut workbook = calamine::open_workbook_auto(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let mut sections = Vec::new();
    for sheet in workbook.sheet_names() {
        let range = workbook.worksheet_range(&sheet)?;
        let mut rows = range
            .rows()
            .map(|row| row.iter().map(|cell| cell.to_string()).collect::<Vec<_>>());
        let Some(headers) = rows.next() else { continue };
        let text = labelled_rows(&headers, rows);
        if !text.is_empty() {
            sections.push(Section {
                heading: sheet,
                text,
            });
        }
    }
    Ok(sections)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_splits_on_headings_and_finds_the_title() {
        let (title, sections) = markdown(
            "# Ghost notes\nintro\n## Speed\nfast\n```\n# not a heading\n```\n### Detail\nvery\n## Other\nx",
            "file",
        );
        assert_eq!(title.as_deref(), Some("Ghost notes"));
        let headings: Vec<&str> = sections.iter().map(|s| s.heading.as_str()).collect();
        assert_eq!(
            headings,
            [
                "Ghost notes",
                "Ghost notes > Speed",
                "Ghost notes > Speed > Detail",
                "Ghost notes > Other"
            ]
        );
        assert!(sections[1].text.contains("# not a heading"));
    }

    #[test]
    fn rows_are_labelled_with_their_headers() {
        let headers = vec!["Ghost".to_string(), "Speed".to_string()];
        let rows = vec![
            vec!["Revenant".to_string(), "3 m/s".to_string()],
            vec!["Shade".to_string(), String::new()],
        ];
        assert_eq!(
            labelled_rows(&headers, rows.into_iter()),
            "Ghost: Revenant | Speed: 3 m/s\nGhost: Shade"
        );
    }

    #[test]
    fn knows_supported_extensions() {
        assert_eq!(kind_for(Path::new("a/Guide.PDF")), Some("pdf"));
        assert_eq!(kind_for(Path::new("notes.md")), Some("markdown"));
        assert_eq!(kind_for(Path::new("tool.exe")), None);
    }
}
