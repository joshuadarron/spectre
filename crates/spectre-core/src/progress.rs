//! What the player has got done so far this investigation, remembered
//! between questions and across a restart of the assistant.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::game::Identification;
use crate::identify::{self, Brief, Observation};
use crate::kb::store::Store;
use crate::paths;

/// Progress older than this belongs to a play session that is long over.
const FORGET_AFTER_SECS: u64 = 6 * 60 * 60;
/// After this long without a word, the player is asked whether what was
/// noted still stands before it is relied on.
const CHECK_BACK_AFTER_SECS: u64 = 20 * 60;
const MAX_NOTES: usize = 12;
const MAX_NOTE_CHARS: usize = 160;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    /// Evidence confirmed and ruled out.
    pub evidence: Observation,
    /// Other things the player said they got done, in their words.
    pub notes: Vec<String>,
    /// Seconds since the Unix epoch.
    pub updated_at: u64,
    /// True when this was noted before this session and the player has not
    /// yet been asked whether it still stands.
    #[serde(skip)]
    pub unconfirmed: bool,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0)
}

impl Progress {
    /// Reads the saved progress for a game. Missing, unreadable or stale
    /// progress is an empty start, never an error: it is only a convenience.
    pub fn load(game_id: &str) -> Self {
        let Ok(path) = paths::progress_file(game_id) else {
            return Self::default();
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(mut progress) = serde_json::from_str::<Progress>(&text) else {
            return Self::default();
        };
        let age = now().saturating_sub(progress.updated_at);
        if age > FORGET_AFTER_SECS {
            return Self::default();
        }
        if age > CHECK_BACK_AFTER_SECS {
            // Evidence is worth asking about after a break. Passing remarks
            // are not: by now nobody remembers what they were about.
            progress.notes.clear();
        }
        // Anything read back from disk was noted before this session began,
        // however recently, and may be about another ghost: it is checked
        // with the player before it is relied on.
        progress.unconfirmed = !progress.is_empty();
        progress
    }

    pub fn save(&mut self, game_id: &str) -> Result<()> {
        self.updated_at = now();
        std::fs::write(
            paths::progress_file(game_id)?,
            serde_json::to_string_pretty(self)?,
        )?;
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.evidence.mentions() == 0 && self.notes.is_empty()
    }

    fn note(&mut self, text: &str) {
        let note: String = text.trim().chars().take(MAX_NOTE_CHARS).collect();
        if note.is_empty()
            || self
                .notes
                .iter()
                .any(|known| known.eq_ignore_ascii_case(&note))
        {
            return;
        }
        self.notes.push(note);
        if self.notes.len() > MAX_NOTES {
            self.notes.remove(0);
        }
    }
}

fn pattern(cell: &'static OnceLock<Regex>, source: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(source).expect("valid pattern"))
}

/// "What do we have so far?"
fn asks_for_progress(question: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"(?i)\b(so far|checklist|recap|where are we|where we('re| are) at|remind me|our progress|what (do|did|have) (we|i) (have|got|get|found|find|done|secured|confirmed)|what evidence (do|did|have) (we|i)|what('s| is| have we) (done|secured|confirmed))\b",
    )
    .is_match(question)
}

/// Whether the message asks something, as opposed to reporting something.
fn is_question(text: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    text.contains('?')
        || pattern(
            &PATTERN,
            r"(?i)^\W*(what|how|why|where|when|which|who|does|do|did|is|are|can|could|should|will|would|tell me|give me|show me)\b",
        )
        .is_match(text)
}

/// "We found the bone", "I just finished the objectives".
///
/// Not "I've already done that": a remark that only means something next to
/// the reply it answers is part of the conversation, for the model to
/// answer. Kept as a note it would be read back later against some other
/// question, as if the player had already done whatever that one is about.
fn is_report(text: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    static LEANING: OnceLock<Regex> = OnceLock::new();
    let leaning = pattern(
        &LEANING,
        r"(?i)\b(got|found|secured|picked up|grabbed|collected|completed|finished|did|done|took|taken|placed|set up|burned|burnt|used|photographed|captured|cleared|tried) (all )?(of )?(that|this|it|those|these|them|one|both|so)\b",
    );
    if leaning.is_match(text) {
        return false;
    }
    pattern(
        &PATTERN,
        r"(?i)\b(we|i)( have|'ve| just| already| finally)* (got|found|secured|picked up|grabbed|collected|completed|finished|did|done|took|taken|placed|set up|burned|burnt|used|photographed|captured|cleared)\b",
    )
    .is_match(text)
}

/// A line reminding the player of what was noted a while ago, shown once.
fn check_back(identification: &Identification, progress: &mut Progress) -> String {
    if !std::mem::take(&mut progress.unconfirmed) {
        return String::new();
    }
    let evidence = &identification.trait_noun;
    let mut had = Vec::new();
    if !progress.evidence.confirmed.is_empty() {
        had.push(progress.evidence.confirmed.join(" + "));
    }
    if !progress.evidence.ruled_out.is_empty() {
        had.push(format!("no {}", progress.evidence.ruled_out.join(" or ")));
    }
    if had.is_empty() {
        return String::new();
    }
    let had = had.join(", ");
    format!(
        "You had this {evidence} from before: **{had}**. Has anything changed, or is that still it? \
         Say \"new contract\" if this is a different {}.\n\n",
        identification.entity_noun
    )
}

/// Answers the message from what has been noted, when that is the right
/// answer: a recap, a shortlist, an acknowledgement. Updates `progress`
/// with anything the message reports. `None` hands the message to the model.
pub fn respond(
    store: &Store,
    identification: &Identification,
    message: &str,
    progress: &mut Progress,
) -> Result<Option<Brief>> {
    let said = identify::observe(message, &identification.traits);
    let words = message.split_whitespace().count();

    if identify::starts_over(message) {
        *progress = Progress::default();
        if said.mentions() == 0 && words <= 8 {
            let text = format!(
                "Fresh start. I've cleared what was noted, so tell me what {} you find.",
                identification.trait_noun
            );
            return Ok(Some(Brief {
                lead: text,
                source: None,
                route: "fresh start",
            }));
        }
    }

    // Evidence left from an earlier session gives way to what the player
    // reports now: it is far more likely a new ghost than the same one.
    let mut dropped = String::new();
    if progress.unconfirmed && said.mentions() > 0 {
        let old: Vec<&String> = progress
            .evidence
            .confirmed
            .iter()
            .chain(&progress.evidence.ruled_out)
            .filter(|known| !said.confirmed.contains(known) && !said.ruled_out.contains(known))
            .collect();
        if !old.is_empty() {
            let old: Vec<&str> = old.into_iter().map(String::as_str).collect();
            dropped = format!(
                "Going by what you just said, and leaving out **{}** from before. Tell me if you still have it.\n\n",
                old.join(", ")
            );
        }
        *progress = Progress::default();
    }

    if said.mentions() == 0 && asks_for_progress(message) && words <= 16 {
        let shown = check_back(identification, progress);
        let Some(mut brief) = identify::checklist(store, identification, &progress.evidence)?
        else {
            return Ok(None);
        };
        if !progress.notes.is_empty() {
            brief.lead.push_str("\n\nAlso noted:\n");
            for note in &progress.notes {
                brief.lead.push_str(&format!("- {note}\n"));
            }
            brief.lead = brief.lead.trim_end().to_string();
        }
        brief.lead.insert_str(0, &shown);
        return Ok(Some(brief));
    }

    if let Some(mut brief) =
        identify::brief(store, identification, message, &mut progress.evidence)?
    {
        let shown = check_back(identification, progress);
        brief.lead.insert_str(0, &shown);
        brief.lead.insert_str(0, &dropped);
        return Ok(Some(brief));
    }

    if said.mentions() == 0 && is_report(message) {
        progress.note(message);
        if !is_question(message) {
            let text = "Noted, I'll keep track of that.".to_string();
            return Ok(Some(Brief {
                lead: text,
                source: None,
                route: "note",
            }));
        }
    }
    Ok(None)
}

/// What has been noted, in a few sentences for the model.
pub fn summary(
    store: &Store,
    identification: &Identification,
    progress: &Progress,
) -> Result<Option<String>> {
    let mut text =
        identify::summary(store, identification, &progress.evidence)?.unwrap_or_default();
    if !progress.notes.is_empty() {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&format!(
            "Earlier the player reported, about other things: \"{}\". These are not about the \
             current question unless they plainly name the same thing; never take them to mean \
             the player has already tried what you are about to suggest.",
            progress.notes.join("\"; \"")
        ));
    }
    Ok(Some(text).filter(|text| !text.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_to_the_coach_is_not_filed_as_a_note() {
        assert!(is_report("We found the bone"));
        assert!(is_report("I just finished the objectives"));
        assert!(!is_report(
            "I've already done that, it's still not doing anything."
        ));
        assert!(!is_report("I tried that"));
        assert!(!is_report("we used it already"));
    }

    #[test]
    fn tells_reports_recaps_and_questions_apart() {
        assert!(asks_for_progress("What do we have so far?"));
        assert!(asks_for_progress("give me the checklist"));
        assert!(!asks_for_progress("how fast is the revenant"));

        assert!(is_report("we found the bone"));
        assert!(is_report("I've just finished the objectives"));
        assert!(!is_report("where is the bone usually"));

        assert!(is_question("we found the bone, what now?"));
        assert!(!is_question("we found the bone"));
    }

    #[test]
    fn notes_are_kept_once_and_capped() {
        let mut progress = Progress::default();
        progress.note("we found the bone");
        progress.note("We found the bone");
        assert_eq!(progress.notes, vec!["we found the bone"]);
        for number in 0..20 {
            progress.note(&format!("we did thing {number}"));
        }
        assert_eq!(progress.notes.len(), MAX_NOTES);
        assert_eq!(progress.notes.last().unwrap(), "we did thing 19");
    }
}
