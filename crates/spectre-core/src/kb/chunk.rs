//! Splits document sections into retrieval-sized chunks.

use super::Section;

/// Upper bound for one chunk, in characters. Small enough that six chunks fit
/// comfortably in the model's context, large enough to keep a rule and its
/// exceptions together.
const MAX_CHARS: usize = 1200;

#[derive(Debug, Clone, PartialEq)]
pub struct Chunk {
    pub section: String,
    pub text: String,
}

pub fn chunk_sections(sections: &[Section]) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    for section in sections {
        let mut current = String::new();
        for line in section
            .text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
        {
            for piece in split_long(line) {
                if !current.is_empty() && current.len() + piece.len() + 1 > MAX_CHARS {
                    chunks.push(Chunk {
                        section: section.heading.clone(),
                        text: std::mem::take(&mut current),
                    });
                }
                if !current.is_empty() {
                    current.push('\n');
                }
                current.push_str(piece);
            }
        }
        if !current.is_empty() {
            chunks.push(Chunk {
                section: section.heading.clone(),
                text: current,
            });
        }
    }
    chunks
}

/// Breaks a single over-long line at sentence ends, or at spaces failing that.
fn split_long(line: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut rest = line;
    while rest.len() > MAX_CHARS {
        let mut limit = MAX_CHARS;
        while !rest.is_char_boundary(limit) {
            limit -= 1;
        }
        let window = &rest[..limit];
        let cut = window
            .rfind(". ")
            .map(|at| at + 1)
            .or_else(|| window.rfind(' '))
            .filter(|at| *at > 0)
            .unwrap_or(limit);
        pieces.push(rest[..cut].trim());
        rest = rest[cut..].trim_start();
    }
    if !rest.is_empty() {
        pieces.push(rest);
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(heading: &str, text: &str) -> Section {
        Section {
            heading: heading.into(),
            text: text.into(),
        }
    }

    #[test]
    fn keeps_short_sections_whole() {
        let chunks = chunk_sections(&[section("Behaviour", "Line one.\n\nLine two.")]);
        assert_eq!(
            chunks,
            vec![Chunk {
                section: "Behaviour".into(),
                text: "Line one.\nLine two.".into()
            }]
        );
    }

    #[test]
    fn splits_at_line_boundaries_when_too_long() {
        let line = "x".repeat(700);
        let chunks = chunk_sections(&[section("S", &format!("{line}\n{line}\n{line}"))]);
        assert_eq!(chunks.len(), 3);
        assert!(chunks.iter().all(|chunk| chunk.text.len() <= MAX_CHARS));
    }

    #[test]
    fn splits_a_single_huge_line_without_losing_text() {
        let sentence = "The ghost hunts at fifty percent sanity. ";
        let line = sentence.repeat(100);
        let chunks = chunk_sections(&[section("S", &line)]);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|chunk| chunk.text.len() <= MAX_CHARS));
        let rejoined: String = chunks
            .iter()
            .map(|chunk| chunk.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(rejoined, line.trim());
    }

    #[test]
    fn drops_empty_sections() {
        assert!(chunk_sections(&[section("Empty", " \n ")]).is_empty());
    }
}
