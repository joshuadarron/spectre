//! HTML to headed plain-text sections.
//!
//! Used for wiki pages (rendered by the wiki, so templates are already
//! expanded) and for general websites. The aim is text a language model can
//! quote from: headings become section paths, tables become labelled rows,
//! and icon-only links (how wikis often show evidence) become their titles.

use ego_tree::NodeRef;
use scraper::{ElementRef, Html, Node, Selector};

use crate::kb::Section;

pub struct Page {
    pub title: Option<String>,
    pub published_at: Option<String>,
    pub sections: Vec<Section>,
}

const SKIPPED_TAGS: &[&str] = &[
    "script", "style", "noscript", "nav", "footer", "header", "form", "svg", "button", "iframe",
    "figure", "select", "template",
];

const SKIPPED_CLASSES: &[&str] = &[
    "toc",
    "mw-editsection",
    "navbox",
    "mw-references-wrap",
    "references",
    "reference",
    "noprint",
    "mw-empty-elt",
    "mw-cite-backlink",
    "printfooter",
    "catlinks",
    "sidebar",
    "advertisement",
    "cookie-banner",
    "comments",
];

fn selector(css: &str) -> Selector {
    Selector::parse(css).expect("valid built-in selector")
}

fn has_class(element: &ElementRef<'_>, wanted: &[&str]) -> bool {
    element
        .value()
        .classes()
        .any(|class| wanted.contains(&class))
}

fn is_skipped(element: &ElementRef<'_>) -> bool {
    let name = element.value().name();
    if SKIPPED_TAGS.contains(&name) || has_class(element, SKIPPED_CLASSES) {
        return true;
    }
    // Sidebars, except the wiki infobox, which is the densest part of a page.
    name == "aside" && !has_class(element, &["portable-infobox"])
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Text of an element on one line. Links with no text of their own (icons)
/// contribute their title, list items are separated by semicolons.
pub fn inline_text(element: ElementRef<'_>) -> String {
    fn visit(node: NodeRef<'_, Node>, out: &mut String) {
        match node.value() {
            Node::Text(text) => out.push_str(text),
            Node::Element(_) => {
                let Some(element) = ElementRef::wrap(node) else {
                    return;
                };
                if is_skipped(&element) {
                    return;
                }
                match element.value().name() {
                    "br" => out.push(' '),
                    "li" => {
                        if !out.trim().is_empty() {
                            out.push_str("; ");
                        }
                        node.children().for_each(|child| visit(child, out));
                    }
                    "a" => {
                        let mut inner = String::new();
                        node.children().for_each(|child| visit(child, &mut inner));
                        if inner.trim().is_empty() {
                            out.push_str(&icon_label(&element));
                            out.push(' ');
                        } else {
                            out.push_str(&inner);
                        }
                    }
                    _ => node.children().for_each(|child| visit(child, out)),
                }
            }
            _ => {}
        }
    }
    let mut out = String::new();
    element.children().for_each(|child| visit(child, &mut out));
    collapse_whitespace(&out)
}

/// What an icon-only link stands for: its title, else its image's alt text.
fn icon_label(link: &ElementRef<'_>) -> String {
    if let Some(title) = link.value().attr("title") {
        return title.to_string();
    }
    link.select(&selector("img[alt]"))
        .next()
        .and_then(|img| img.value().attr("alt"))
        .unwrap_or_default()
        .to_string()
}

struct Walker {
    root_heading: String,
    /// Open headings as `(level, text)`, outermost first.
    headings: Vec<(u8, String)>,
    line: String,
    lines: Vec<String>,
    sections: Vec<Section>,
}

impl Walker {
    fn flush_line(&mut self) {
        let line = collapse_whitespace(&self.line);
        self.line.clear();
        if !line.is_empty() && line != "-" {
            self.lines.push(line);
        }
    }

    fn push_line(&mut self, line: String) {
        self.flush_line();
        if !line.is_empty() {
            self.lines.push(line);
        }
    }

    fn heading_path(&self) -> String {
        if self.headings.is_empty() {
            self.root_heading.clone()
        } else {
            self.headings
                .iter()
                .map(|(_, text)| text.as_str())
                .collect::<Vec<_>>()
                .join(" > ")
        }
    }

    fn close_section(&mut self) {
        self.flush_line();
        if !self.lines.is_empty() {
            let text = std::mem::take(&mut self.lines).join("\n");
            self.sections.push(Section {
                heading: self.heading_path(),
                text,
            });
        }
    }

    fn open_heading(&mut self, level: u8, text: String) {
        self.close_section();
        while self.headings.last().is_some_and(|(open, _)| *open >= level) {
            self.headings.pop();
        }
        if !text.is_empty() {
            self.headings.push((level, text));
        }
    }

    fn walk_children(&mut self, node: NodeRef<'_, Node>) {
        for child in node.children() {
            self.walk(child);
        }
    }

    fn walk(&mut self, node: NodeRef<'_, Node>) {
        let element = match node.value() {
            Node::Text(text) => {
                self.line.push_str(text);
                return;
            }
            Node::Element(_) => match ElementRef::wrap(node) {
                Some(element) => element,
                None => return,
            },
            _ => return,
        };
        if is_skipped(&element) {
            return;
        }
        match element.value().name() {
            name @ ("h1" | "h2" | "h3" | "h4" | "h5" | "h6") => {
                let level = name.as_bytes()[1] - b'0';
                self.open_heading(level, inline_text(element));
            }
            "br" => self.flush_line(),
            "aside" => self.infobox(element),
            "table" => self.table(element),
            "li" => {
                self.flush_line();
                self.line.push_str("- ");
                self.walk_children(node);
                self.flush_line();
            }
            "a" => {
                let before = self.line.len();
                self.walk_children(node);
                if self.line[before..].trim().is_empty() {
                    self.line.push_str(&icon_label(&element));
                    self.line.push(' ');
                }
            }
            "img" => {}
            "p" | "div" | "ul" | "ol" | "blockquote" | "section" | "article" | "main" | "dl"
            | "dt" | "dd" | "pre" | "figcaption" | "details" | "summary" => {
                self.flush_line();
                self.walk_children(node);
                self.flush_line();
            }
            _ => self.walk_children(node),
        }
    }

    /// A Fandom "portable infobox": labelled values and grouped icon rows.
    fn infobox(&mut self, infobox: ElementRef<'_>) {
        for item in infobox.select(&selector(".pi-data")) {
            let label = item
                .select(&selector(".pi-data-label"))
                .next()
                .map(inline_text);
            let value = item
                .select(&selector(".pi-data-value"))
                .next()
                .map(inline_text);
            if let (Some(label), Some(value)) = (label, value) {
                if !value.is_empty() {
                    self.push_line(format!("{label}: {value}"));
                }
            }
        }
        for group in infobox.select(&selector(".pi-group")) {
            let Some(header) = group
                .select(&selector(".pi-header"))
                .next()
                .map(inline_text)
            else {
                continue;
            };
            let values: Vec<String> = group
                .select(&selector(".pi-smart-data-value"))
                .map(inline_text)
                .filter(|value| !value.is_empty())
                .collect();
            if !values.is_empty() {
                self.push_line(format!("{header}: {}", values.join(", ")));
            }
        }
    }

    /// Rows become `Header: cell | Header: cell` so each line stands alone.
    fn table(&mut self, table: ElementRef<'_>) {
        self.flush_line();
        let row_selector = selector("tr");
        let cell_selector = selector("th, td");
        let mut headers: Vec<String> = Vec::new();
        for (index, row) in table.select(&row_selector).enumerate() {
            let cells: Vec<ElementRef<'_>> = row.select(&cell_selector).collect();
            if cells.is_empty() {
                continue;
            }
            let texts: Vec<String> = cells.iter().map(|cell| inline_text(*cell)).collect();
            if index == 0 && cells.iter().all(|cell| cell.value().name() == "th") {
                headers = texts;
                continue;
            }
            let line = if headers.len() == texts.len() {
                headers
                    .iter()
                    .zip(&texts)
                    .filter(|(_, cell)| !cell.is_empty())
                    .map(|(header, cell)| {
                        if header.is_empty() {
                            cell.clone()
                        } else {
                            format!("{header}: {cell}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" | ")
            } else {
                texts
                    .into_iter()
                    .filter(|cell| !cell.is_empty())
                    .collect::<Vec<_>>()
                    .join(" | ")
            };
            self.push_line(line);
        }
    }
}

fn sections_under(root: ElementRef<'_>, root_heading: &str) -> Vec<Section> {
    let mut walker = Walker {
        root_heading: root_heading.to_string(),
        headings: Vec::new(),
        line: String::new(),
        lines: Vec::new(),
        sections: Vec::new(),
    };
    walker.walk_children(*root);
    walker.close_section();
    walker.sections
}

/// Sections of an HTML fragment, such as a wiki's rendered page body.
/// Text before the first heading is filed under `root_heading`.
pub fn fragment_sections(html: &str, root_heading: &str) -> Vec<Section> {
    let document = Html::parse_fragment(html);
    sections_under(document.root_element(), root_heading)
}

/// Title, publication date and sections of a whole web page.
pub fn extract_page(html: &str) -> Page {
    let document = Html::parse_document(html);
    let meta = |css: &str| {
        document
            .select(&selector(css))
            .next()
            .and_then(|element| element.value().attr("content"))
            .map(|content| collapse_whitespace(content))
            .filter(|content| !content.is_empty())
    };
    let title = meta("meta[property='og:title']").or_else(|| {
        document
            .select(&selector("title"))
            .next()
            .map(|element| collapse_whitespace(&element.text().collect::<String>()))
            .filter(|title| !title.is_empty())
    });
    let published_at = meta("meta[property='article:published_time']")
        .or_else(|| meta("meta[name='date']"))
        .or_else(|| {
            document
                .select(&selector("time[datetime]"))
                .next()
                .and_then(|element| element.value().attr("datetime"))
                .map(str::to_string)
        });
    // The most specific content container that exists.
    let root = [
        ".mw-parser-output",
        "article",
        "main",
        "[role='main']",
        "body",
    ]
    .iter()
    .find_map(|css| document.select(&selector(css)).next())
    .unwrap_or_else(|| document.root_element());
    let root_heading = title.clone().unwrap_or_else(|| "Page".to_string());
    Page {
        title,
        published_at,
        sections: sections_under(root, &root_heading),
    }
}

/// Titles (or alt texts) of the links matched by `css` in an HTML fragment.
pub fn link_titles(html: &str, css: &str) -> Vec<String> {
    let Ok(selector) = Selector::parse(css) else {
        return Vec::new();
    };
    let document = Html::parse_fragment(html);
    let mut titles: Vec<String> = Vec::new();
    for link in document.select(&selector) {
        let text = inline_text(link);
        let title = if text.is_empty() {
            icon_label(&link)
        } else {
            text
        };
        if !title.is_empty() && !titles.contains(&title) {
            titles.push(title);
        }
    }
    titles
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIKI: &str = r#"<div class="mw-parser-output">
      <aside class="portable-infobox">
        <div class="pi-item pi-data"><h3 class="pi-data-label">Strength</h3>
          <div class="pi-data-value"><ul><li>Fast</li><li>Loud</li></ul></div></div>
        <section class="pi-item pi-group"><h2 class="pi-item pi-header">Evidence</h2>
          <div class="pi-smart-data-value" data-source="Evidence1"><a href="/wiki/Ghost_Orb" title="Ghost Orb"><img alt="orb"></a></div>
          <div class="pi-smart-data-value" data-source="Evidence2"><a href="/wiki/Ultraviolet" title="Ultraviolet"><img alt="uv"></a></div>
        </section>
      </aside>
      <p>The <b>Banshee</b> is a ghost.<sup class="reference">[1]</sup></p>
      <div class="toc">Contents</div>
      <h2><span class="mw-headline">Behaviour</span><span class="mw-editsection">[edit]</span></h2>
      <h3>Hunting</h3>
      <ul><li>Targets one player</li><li>Hunts at 50% sanity</li></ul>
      <h2>Trivia</h2>
      <table><tr><th>Speed</th><th>Value</th></tr><tr><td>Base</td><td>1.7 m/s</td></tr></table>
    </div>"#;

    #[test]
    fn wiki_fragment_becomes_headed_sections() {
        let sections = fragment_sections(WIKI, "Banshee");
        assert_eq!(
            sections,
            vec![
                Section {
                    heading: "Banshee".into(),
                    text: "Strength: Fast; Loud\nEvidence: Ghost Orb, Ultraviolet\nThe Banshee is a ghost.".into(),
                },
                Section {
                    heading: "Behaviour > Hunting".into(),
                    text: "- Targets one player\n- Hunts at 50% sanity".into(),
                },
                Section { heading: "Trivia".into(), text: "Speed: Base | Value: 1.7 m/s".into() },
            ]
        );
    }

    #[test]
    fn icon_links_yield_their_titles() {
        assert_eq!(
            link_titles(WIKI, "aside.portable-infobox [data-source^='Evidence'] a"),
            vec!["Ghost Orb".to_string(), "Ultraviolet".to_string()]
        );
    }

    #[test]
    fn web_page_uses_article_and_metadata() {
        let page = extract_page(
            r#"<html><head><title> My Guide </title>
               <meta property="article:published_time" content="2025-03-01T10:00:00Z"></head>
               <body><nav>Menu</nav><article><h1>Guide</h1><p>Hide in closets.</p></article>
               <footer>Copyright</footer></body></html>"#,
        );
        assert_eq!(page.title.as_deref(), Some("My Guide"));
        assert_eq!(page.published_at.as_deref(), Some("2025-03-01T10:00:00Z"));
        assert_eq!(
            page.sections,
            vec![Section {
                heading: "Guide".into(),
                text: "Hide in closets.".into()
            }]
        );
    }
}
