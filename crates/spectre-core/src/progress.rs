//! What the player has got done so far this investigation, remembered
//! between questions and across a restart of the assistant.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::atomic;
use crate::game::Identification;
use crate::identify::{self, Brief, Observation};
use crate::kb::store::Store;
use crate::paths;

/// Evidence noted longer ago than this belongs to a play session that is
/// long over.
const FORGET_AFTER_SECS: u64 = 6 * 60 * 60;
/// After this long without a word from the player, they are asked whether
/// what was noted still stands before it is relied on.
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
    /// When what is noted last changed or was confirmed by the player, in
    /// seconds since the Unix epoch. Asking about something else does not
    /// move it.
    pub updated_at: u64,
    /// True when this was noted before this session, or before a long
    /// silence, and the player has not yet said whether it still stands.
    #[serde(skip)]
    pub unconfirmed: bool,
    /// Whether the player has been shown the question that asks.
    #[serde(skip)]
    asked: bool,
    /// When the player was last heard from in this session.
    #[serde(skip)]
    heard_at: u64,
    /// Evidence the last reply asked the player about, having heard its
    /// name without a result. A plain "yes" next confirms it.
    #[serde(skip)]
    asked_about: Vec<String>,
    /// What was noted before the last change, for "undo". One step back,
    /// kept in memory only.
    #[serde(skip)]
    previous: Option<Box<Progress>>,
    /// Whether the message before this one made that change. Only then can
    /// "that's wrong" be about it, and not about the coach's last answer.
    #[serde(skip)]
    just_changed: bool,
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

    pub fn save(&self, game_id: &str) -> Result<()> {
        atomic::write(
            &paths::progress_file(game_id)?,
            serde_json::to_string_pretty(self)?,
        )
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

/// "Confirmed + Confirmed, no Ruled Out", or nothing when none is noted.
fn had(evidence: &Observation) -> String {
    let mut had = Vec::new();
    if !evidence.confirmed.is_empty() {
        had.push(evidence.confirmed.join(" + "));
    }
    if !evidence.ruled_out.is_empty() {
        had.push(format!("no {}", evidence.ruled_out.join(" or ")));
    }
    had.join(", ")
}

/// A line asking whether what was noted a while ago still stands. Showing
/// it settles nothing: the evidence stays unconfirmed until the player
/// answers, reports evidence or starts over.
fn check_back(identification: &Identification, progress: &mut Progress) -> String {
    if !progress.unconfirmed {
        return String::new();
    }
    let had = had(&progress.evidence);
    if had.is_empty() {
        return String::new();
    }
    progress.asked = true;
    let evidence = &identification.trait_noun;
    format!(
        "You had this {evidence} from before: **{had}**. Has anything changed, or is that still it? \
         Say \"new contract\" if this is a different {}.\n\n",
        identification.entity_noun
    )
}

/// "Yes, still the same": the answer to the question `check_back` asks.
fn confirms(message: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    message.split_whitespace().count() <= 8
        && !is_question(message)
        && pattern(
            &PATTERN,
            r"(?i)(^\W*(yes|yeah|yep|yup|correct|right|same|still)\b|\b(still (it|the same|that|have (it|that|them|those))|same (ghost|one|contract)|nothing('s| has)? changed|no change|that('s| is) (still )?(it|right|correct))\b)",
        )
        .is_match(message)
}

/// A plain "yes" to the clarifying question: "yes", "yeah we did", "we
/// found it". The whole message has to be that and nothing more, so "we
/// did not", "we have nothing" and "yes but not yet" confirm nothing.
fn says_yes(message: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let words = message.split_whitespace().count();
    (1..=5).contains(&words)
        && !message.contains('?')
        && pattern(
            &PATTERN,
            r"(?i)^\W*(?:(?:yes|yeah|yep|yup|correct|affirmative|definitely)\W+)*(?:yes|yeah|yep|yup|correct|affirmative|definitely|(?:we|i|it|they) (?:do|did|have)|(?:(?:we|i) )?(?:found|got|have|saw) (?:it|them|that|those))\W*$",
        )
        .is_match(message)
}

/// Applies the age limits to what is noted, by the clock at this message.
/// Returns a line for the player when something was forgotten.
fn expire(identification: &Identification, progress: &mut Progress, now: u64) -> String {
    let mut notice = String::new();
    if !progress.is_empty() {
        let last_word = progress.updated_at.max(progress.heard_at);
        if now.saturating_sub(progress.updated_at) > FORGET_AFTER_SECS {
            if progress.evidence.mentions() > 0 {
                notice = format!(
                    "It has been a while, so I've dropped the {} noted before: **{}**.\n\n",
                    identification.trait_noun,
                    had(&progress.evidence)
                );
            }
            *progress = Progress::default();
        } else if now.saturating_sub(last_word) > CHECK_BACK_AFTER_SECS {
            // Evidence is worth asking about after a break. Passing remarks
            // are not: by now nobody remembers what they were about.
            progress.notes.clear();
            progress.unconfirmed = true;
        }
    }
    // Only evidence waits on the player's word.
    progress.unconfirmed &= progress.evidence.mentions() > 0;
    progress.heard_at = now;
    notice
}

/// Whether the whole message is one of `phrases`, lead-in words aside.
fn is_only(cell: &'static OnceLock<Regex>, phrases: &str, message: &str) -> bool {
    pattern(
        cell,
        &format!(
            r"(?i)^[\s,.!]*(?:(?:ok|okay|no|wait|sorry|oops|spectre|coach|please)[\s,.!]+)*(?:{phrases})(?:[\s,.!]+please)?[\s,.!]*$"
        ),
    )
    .is_match(&message.replace(['\u{2019}', '\u{2018}'], "'"))
}

/// "Undo", "scratch that": the whole message asks for the last change to
/// be taken back.
fn undoes(message: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    is_only(&PATTERN, r"undo(?: (?:that|it))?|scratch that|take that back", message)
}

/// "That's wrong", "never mind that": an undo only straight after a change.
/// Said at any other time it is about the coach's last answer, and taking
/// back evidence noted several turns ago would be a silent loss.
fn disputes(message: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    is_only(&PATTERN, r"that's wrong|that is wrong|never mind that", message)
}

/// Puts back what was noted before the last change, a reset included.
fn undo(progress: &mut Progress, now: u64) -> Brief {
    let lead = match progress.previous.take() {
        Some(previous) => {
            *progress = Progress {
                heard_at: now,
                updated_at: now,
                asked_about: Vec::new(),
                just_changed: false,
                ..*previous
            };
            let had = had(&progress.evidence);
            if had.is_empty() {
                "Undone. No evidence is noted now.".to_string()
            } else {
                format!("Undone. Back to **{had}**.")
            }
        }
        None => "Nothing to undo.".to_string(),
    };
    Brief {
        lead,
        source: None,
        route: "undo",
    }
}

/// One short line naming the evidence a message added: "Noted: **Ghost
/// Orb**. Ruled out: **Spirit Box**."
fn change_line(before: &Observation, after: &Observation) -> String {
    let added = |before: &[String], after: &[String]| -> Vec<String> {
        after.iter().filter(|name| !before.contains(name)).cloned().collect()
    };
    let mut line = Vec::new();
    let noted = added(&before.confirmed, &after.confirmed);
    if !noted.is_empty() {
        line.push(format!("Noted: **{}**.", noted.join(", ")));
    }
    let ruled_out = added(&before.ruled_out, &after.ruled_out);
    if !ruled_out.is_empty() {
        line.push(format!("Ruled out: **{}**.", ruled_out.join(", ")));
    }
    if line.is_empty() {
        return String::new();
    }
    format!("{}\n\n", line.join(" "))
}

/// What to do with a message, going by what has been noted.
pub struct Response {
    /// The whole reply, when what has been noted answers the message: a
    /// recap, a shortlist, an acknowledgement. `None` hands the message to
    /// the model.
    pub brief: Option<Brief>,
    /// What the player has to be told whoever answers: every change to
    /// what is noted ("Noted: **Ghost Orb**.", "Fresh start."), saved
    /// evidence having been dropped. Already part of `brief` when there is
    /// one; otherwise it goes in front of the model's reply.
    pub notice: String,
}

/// Answers the message from what has been noted, when that is the right
/// answer. Updates `progress` with anything the message reports.
///
/// What the message is (a report, a question, a statement that the player
/// is starting over) is worked out before `progress` is touched: a question
/// or an unclear remark never writes, wipes or resets evidence. Every
/// change is named at the start of the reply, and "undo" takes the last
/// one back.
pub fn respond(
    store: &Store,
    identification: &Identification,
    message: &str,
    progress: &mut Progress,
) -> Result<Response> {
    respond_at(store, identification, message, progress, now())
}

fn respond_at(
    store: &Store,
    identification: &Identification,
    message: &str,
    progress: &mut Progress,
    now: u64,
) -> Result<Response> {
    let mut notice = expire(identification, progress, now);
    let just_changed = std::mem::take(&mut progress.just_changed);
    if undoes(message) || (just_changed && disputes(message)) {
        let mut brief = undo(progress, now);
        brief.lead.insert_str(0, &notice);
        return Ok(Response { brief: Some(brief), notice });
    }
    let mut earlier = progress.previous.take();
    let before = progress.clone();
    let mut brief = match answer_from(store, identification, message, progress, &mut notice) {
        Ok(brief) => brief,
        Err(err) => {
            // Evidence may already be merged in. Kept, it would be stored
            // without the player ever having been shown its "Noted" line.
            *progress = Progress {
                previous: earlier,
                just_changed,
                ..before
            };
            return Err(err);
        }
    };
    let evidence_changed = before.evidence != progress.evidence;
    let notes_changed = before.notes != progress.notes;
    if evidence_changed || notes_changed {
        progress.updated_at = now;
    }
    if evidence_changed || (notes_changed && identify::starts_over(message)) {
        notice.insert_str(0, &change_line(&before.evidence, &progress.evidence));
        progress.previous = Some(Box::new(before));
        progress.just_changed = true;
    } else {
        // A remark jotted down is not what "undo" is for: the last change
        // to the evidence stays the one that can be taken back, and taking
        // it back keeps the remark.
        if let Some(earlier) = &mut earlier {
            for note in progress.notes.iter().filter(|note| !before.notes.contains(note)) {
                earlier.note(note);
            }
        }
        progress.previous = earlier;
    }
    if let Some(brief) = &mut brief {
        brief.lead.insert_str(0, &notice);
        brief.lead = brief.lead.trim_end().to_string();
        if brief.lead.is_empty() {
            brief.lead = "That was noted already.".to_string();
        }
    }
    Ok(Response { brief, notice })
}

fn answer_from(
    store: &Store,
    identification: &Identification,
    message: &str,
    progress: &mut Progress,
    notice: &mut String,
) -> Result<Option<Brief>> {
    let mut reading = identify::read(message, identification);
    let words = message.split_whitespace().count();
    // "Yes" to "did you find it?" reports what was asked about. Anything
    // else leaves it unstored.
    let asked_about = std::mem::take(&mut progress.asked_about);
    let answered = !asked_about.is_empty() && reading == identify::Reading::default() && says_yes(message);
    if answered {
        reading.said.confirmed = asked_about;
    }
    let said = &reading.said;
    // Evidence a question asks to have looked up: answered, never stored.
    let named = reading.put_forward().mentions();

    if identify::starts_over(message) {
        let heard_at = progress.heard_at;
        *progress = Progress {
            heard_at,
            ..Progress::default()
        };
        if named == 0 && reading.unclear.is_empty() && words <= 8 {
            let text = format!(
                "Fresh start. I've cleared what was noted, so tell me what {} you find. Say \"undo\" if that was a mistake.",
                identification.trait_noun
            );
            return Ok(Some(Brief {
                lead: text,
                source: None,
                route: "fresh start",
            }));
        }
        // The rest of the message is still answered, by whichever route.
        notice.push_str("Fresh start: I've cleared what was noted before. Say \"undo\" if that was a mistake.\n\n");
    }

    if progress.unconfirmed
        && progress.asked
        && named == 0
        && reading.unclear.is_empty()
        && confirms(message)
    {
        progress.unconfirmed = false;
        progress.updated_at = progress.heard_at;
        return Ok(Some(Brief {
            lead: format!("Got it, keeping **{}**.", had(&progress.evidence)),
            source: None,
            route: "kept",
        }));
    }

    // Evidence left from an earlier session gives way to what the player
    // reports now: it is far more likely a new ghost than the same one.
    // Only a report does this, and the player is told on every route.
    if progress.unconfirmed && said.mentions() > 0 {
        let old: Vec<&str> = progress
            .evidence
            .confirmed
            .iter()
            .chain(&progress.evidence.ruled_out)
            .filter(|known| !said.confirmed.contains(known) && !said.ruled_out.contains(known))
            .map(String::as_str)
            .collect();
        if !old.is_empty() {
            notice.push_str(&format!(
                "Going by what you just said, and leaving out **{}** from before. Tell me if you still have it.\n\n",
                old.join(", ")
            ));
        }
        let heard_at = progress.heard_at;
        *progress = Progress {
            heard_at,
            ..Progress::default()
        };
    }

    // Evidence named without a result is asked about, not stored. Only for
    // a short remark: a question or a long description is for the model.
    if !reading.unclear.is_empty() && !is_question(message) && words <= 12 {
        let ask = identify::clarifying_question(&reading.unclear);
        // With several named, a "yes" would not say which: the question
        // asks which one, and only a report that names it is stored.
        if reading.unclear.len() == 1 {
            progress.asked_about = reading.unclear.clone();
        }
        if named == 0 {
            return Ok(Some(Brief {
                lead: ask,
                source: None,
                route: "clarify",
            }));
        }
        notice.push_str(&format!("{ask}\n\n"));
    }

    if named == 0 && asks_for_progress(message) && words <= 16 {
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
        identify::brief(store, identification, message, &reading, &mut progress.evidence)?
    {
        let shown = check_back(identification, progress);
        brief.lead.insert_str(0, &shown);
        return Ok(Some(brief));
    }
    if answered {
        // The line naming what was noted is the whole reply.
        return Ok(Some(Brief {
            lead: String::new(),
            source: None,
            route: "note",
        }));
    }

    if named == 0 && reading.unclear.is_empty() && is_report(message) {
        if !is_question(message) {
            progress.note(message);
            let text = "Noted, I'll keep track of that.".to_string();
            return Ok(Some(Brief {
                lead: text,
                source: None,
                route: "note",
            }));
        }
        // The model answers the question, so nothing else would say that
        // the report in it was kept. Only the report is kept, not the
        // question asked along with it.
        if let Some(report) = report_within(message) {
            let known = progress.notes.clone();
            progress.note(report);
            if let Some(note) = progress.notes.last().filter(|note| !known.contains(note)) {
                notice.push_str(&format!("Noted for later: \"{note}\"\n\n"));
            }
        }
    }
    Ok(None)
}

/// Longest report kept out of a message that also asks something.
const MAX_REPORT_WORDS: usize = 10;

/// The short report in a message that also asks something: "we found the
/// bone" in "we found the bone, what now?".
///
/// A long sentence is the player describing what they are asking about ("I
/// found the ghost room and the ghost isn't doing anything when I stand in
/// it, what is that?"), which is for the model to answer, not progress to
/// read back later.
fn report_within(message: &str) -> Option<&str> {
    message
        .split(['.', '!', '?', ',', ';'])
        .map(str::trim)
        .find(|part| {
            is_report(part)
                && !is_question(part)
                && part.split_whitespace().count() <= MAX_REPORT_WORDS
        })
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

    const NOW: u64 = 1_800_000_000;

    fn identification() -> Identification {
        crate::game::GameProfile::parse(include_str!("../../../games/phasmophobia.toml"))
            .unwrap()
            .identification
            .unwrap()
    }

    /// Sends messages a second apart, starting at `at`, to a knowledge base
    /// with no table imported: every reply that needs one goes to the model.
    fn say(progress: &mut Progress, at: u64, messages: &[&str]) -> Vec<Response> {
        let store = Store::in_memory().unwrap();
        messages
            .iter()
            .enumerate()
            .map(|(turn, message)| {
                respond_at(&store, &identification(), message, progress, at + turn as u64).unwrap()
            })
            .collect()
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    /// Freezing Temperatures and Ghost Orb, as read back from disk after a
    /// restart 90 seconds after they were noted.
    fn saved() -> Progress {
        Progress {
            evidence: Observation {
                confirmed: names(&["Freezing Temperatures", "Ghost Orb"]),
                ruled_out: vec![],
            },
            updated_at: NOW - 90,
            unconfirmed: true,
            ..Progress::default()
        }
    }

    #[test]
    fn a_question_about_equipment_records_no_evidence() {
        for question in [
            "how does the spirit box work",
            "does the spirit box need the lights off",
            "where do I put the EMF reader",
            "is it dangerous to read the book",
            "why is my uv light flickering",
            "are fingerprints visible without a light",
            "how do I use the dots projector?",
        ] {
            let mut progress = Progress::default();
            let replies = say(&mut progress, NOW, &[question]);
            assert!(replies[0].brief.is_none(), "{question}");
            assert!(replies[0].notice.is_empty(), "{question}");
            assert_eq!(progress.evidence, Observation::default(), "{question}");
        }
        // A real Shade: the question in between must not turn it into a Moroi.
        let mut progress = Progress::default();
        say(
            &mut progress,
            NOW,
            &["we got freezing temps", "how does the spirit box work", "we found ghost writing"],
        );
        assert_eq!(
            progress.evidence.confirmed,
            names(&["Freezing Temperatures", "Ghost Writing"])
        );
    }

    #[test]
    fn a_negative_result_is_never_stored_as_confirmed() {
        let mut progress = Progress::default();
        say(
            &mut progress,
            NOW,
            &[
                "we got freezing temps",
                "the spirit box isn't responding",
                "EMF only goes up to 3",
                "we found ghost writing",
            ],
        );
        assert_eq!(
            progress.evidence,
            Observation {
                confirmed: names(&["Freezing Temperatures", "Ghost Writing"]),
                ruled_out: names(&["Spirit Box"]),
            }
        );
    }

    #[test]
    fn unclear_wording_gets_a_question_and_stores_nothing() {
        let mut progress = Progress::default();
        let replies = say(&mut progress, NOW, &["the spirit box is acting weird"]);
        let brief = replies[0].brief.as_ref().unwrap();
        assert_eq!(brief.route, "clarify");
        assert!(brief.lead.contains("**Spirit Box**"));
        assert!(progress.is_empty());
        // A plain "yes" answers the question that was asked.
        let replies = say(&mut progress, NOW, &["yes"]);
        assert_eq!(replies[0].brief.as_ref().unwrap().route, "note");
        assert_eq!(progress.evidence.confirmed, names(&["Spirit Box"]));
        // And only that question: a later "yes" is just a word.
        say(&mut progress, NOW, &["ok new contract", "I'm going in with the spirit box", "how fast is the revenant", "yes"]);
        assert!(progress.is_empty());
        // Inside a question it is the model's to answer, without a detour.
        let replies = say(&mut progress, NOW, &["the spirit box is acting weird, is that normal?"]);
        assert!(replies[0].brief.is_none() && replies[0].notice.is_empty());
        assert!(progress.is_empty());
    }

    #[test]
    fn only_a_plain_yes_confirms_what_was_asked_about() {
        for (reply, yes) in [
            ("yes", true),
            ("Yeah.", true),
            ("yeah we did", true),
            ("we did", true),
            ("yes found it", true),
            ("yes we found it", true),
            ("I have it", true),
            ("yes it did", true),
            ("we did not", false),
            ("we have not", false),
            ("I do not", false),
            ("we have nothing", false),
            ("we haven't", false),
            ("I have no idea", false),
            ("yes but not yet", false),
            ("yeah nope", false),
            ("no", false),
            ("not yet", false),
            ("no we didn't", false),
            ("we did it wrong", false),
            ("I have the wrong tool", false),
            ("yes?", false),
            ("", false),
        ] {
            assert_eq!(says_yes(reply), yes, "{reply}");
            let mut progress = Progress::default();
            say(&mut progress, NOW, &["the spirit box is acting weird", reply]);
            let stored = if yes { names(&["Spirit Box"]) } else { vec![] };
            assert_eq!(progress.evidence.confirmed, stored, "{reply}");
            assert!(progress.evidence.ruled_out.is_empty(), "{reply}");
        }
        // A reply that names the evidence is read as any report is.
        let mut progress = Progress::default();
        say(&mut progress, NOW, &["the spirit box is acting weird", "no spirit box"]);
        assert_eq!(progress.evidence.ruled_out, names(&["Spirit Box"]));
        assert!(progress.evidence.confirmed.is_empty());
    }

    #[test]
    fn evidence_still_to_find_gets_a_question_and_stores_nothing() {
        for remark in [
            "we're just missing orbs",
            "no orbs yet",
            "we haven't confirmed spirit box",
            "I have dots set up",
            "Demons have freezing",
            "it's freezing or orbs",
        ] {
            let mut progress = Progress::default();
            let replies = say(&mut progress, NOW, &["we found ghost writing", remark]);
            assert_eq!(replies[1].brief.as_ref().unwrap().route, "clarify", "{remark}");
            assert_eq!(
                progress.evidence,
                Observation { confirmed: names(&["Ghost Writing"]), ruled_out: vec![] },
                "{remark}"
            );
        }
        // "Yes" to a question about two does not say which one.
        let mut progress = Progress::default();
        let replies = say(&mut progress, NOW, &["it's freezing or orbs", "yes"]);
        assert!(replies[0].brief.as_ref().unwrap().lead.contains("Which is it?"));
        assert!(progress.is_empty());
        say(&mut progress, NOW, &["it's freezing or orbs", "we have orbs"]);
        assert_eq!(progress.evidence.confirmed, names(&["Ghost Orb"]));
        // A result in a clause of its own is read with the name before it.
        for report in ["Spirit box, no response", "Spirit box. No response.", "we have spirit box but it's not responding"] {
            let mut progress = Progress::default();
            say(&mut progress, NOW, &[report]);
            assert!(progress.evidence.confirmed.is_empty(), "{report}");
        }
        // Another game's evidence is not asked about either.
        let mut progress = Progress::default();
        let replies = say(&mut progress, NOW, &["we found ghost writing", "we had orbs last game"]);
        assert!(replies[1].brief.is_none());
        assert_eq!(progress.evidence.confirmed, names(&["Ghost Writing"]));
    }

    #[test]
    fn a_lookup_question_is_answered_without_being_stored() {
        for question in [
            "Which ghost has freezing and orbs?",
            "What ghosts don't have spirit box?",
            "could it be a mare with emf 5",
        ] {
            let mut progress = Progress::default();
            say(&mut progress, NOW, &["we got ghost writing", question]);
            assert_eq!(progress.evidence.confirmed, names(&["Ghost Writing"]), "{question}");
            assert!(progress.evidence.ruled_out.is_empty(), "{question}");
            // After a restart it does not replace what was saved either.
            let mut progress = saved();
            let replies = say(&mut progress, NOW, &[question]);
            assert!(replies[0].notice.is_empty(), "{question}");
            assert_eq!(progress.evidence, saved().evidence, "{question}");
            assert!(progress.unconfirmed, "{question}");
        }
    }

    #[test]
    fn a_question_does_not_discard_unconfirmed_evidence() {
        for question in [
            "how does the spirit box work",
            "where do I put the EMF reader",
            "With the spirit box, do we need the lights off?",
            "If I have the spirit box, does it hunt faster?",
        ] {
            let mut progress = saved();
            let replies = say(&mut progress, NOW, &[question]);
            assert!(replies[0].brief.is_none() && replies[0].notice.is_empty());
            assert_eq!(progress.evidence, saved().evidence, "{question}");
            assert!(progress.unconfirmed);
        }
    }

    #[test]
    fn dropping_saved_evidence_is_announced_on_the_model_route() {
        let mut progress = saved();
        // No table is imported, so this report is answered by the model.
        let replies = say(&mut progress, NOW, &["we found ghost writing"]);
        assert!(replies[0].brief.is_none());
        assert!(replies[0]
            .notice
            .contains("leaving out **Freezing Temperatures, Ghost Orb**"));
        assert_eq!(progress.evidence.confirmed, names(&["Ghost Writing"]));
        assert!(!progress.unconfirmed);
    }

    #[test]
    fn a_question_containing_reset_keeps_evidence() {
        for question in [
            "how do I reset the breaker",
            "does the next ghost event drain sanity",
            "what happens if I reset the fuse box while the ghost is hunting us",
            "is there a different map with a smaller kitchen",
            "we have no evidence of a hunt yet",
            "don't start over",
            "it's not a different ghost",
            "we'll get it next game",
            "we have zero evidence so far",
            "zero evidence so far",
            "bring salt, next game",
            "we won't start over",
            "new contract after this one",
        ] {
            let mut progress = Progress::default();
            let replies = say(&mut progress, NOW, &["we got freezing temps", question]);
            assert!(
                replies[1].brief.as_ref().is_none_or(|brief| brief.route != "fresh start"),
                "{question}"
            );
            assert_eq!(
                progress.evidence.confirmed,
                names(&["Freezing Temperatures"]),
                "{question}"
            );
        }
    }

    #[test]
    fn starting_over_is_always_announced() {
        let mut progress = Progress::default();
        let replies = say(&mut progress, NOW, &["we got freezing temps", "ok new contract"]);
        assert_eq!(replies[1].brief.as_ref().unwrap().route, "fresh start");
        assert!(progress.is_empty());

        // Too long for the stock reply: the model answers, under the notice.
        let replies = say(
            &mut progress,
            NOW,
            &[
                "we got freezing temps",
                "New contract. What should we look for when the ghost keeps slamming doors and throwing plates around the kitchen?",
            ],
        );
        assert!(replies[1].brief.is_none());
        assert!(replies[1].notice.starts_with("Fresh start"));
        assert!(progress.is_empty());
    }

    #[test]
    fn every_change_is_named_at_the_start_of_the_reply() {
        // No table is imported, so reports go to the model: the line is in
        // the notice, which is shown in front of the model's reply.
        let mut progress = Progress::default();
        let replies = say(
            &mut progress,
            NOW,
            &[
                "we got freezing temps",
                "no spirit box",
                "we have orbs and no fingerprints",
                "we got freezing temps",
                "how fast is the revenant",
                "We have orbs, right?",
            ],
        );
        assert!(replies.iter().all(|reply| reply.brief.is_none()));
        assert_eq!(replies[0].notice, "Noted: **Freezing Temperatures**.\n\n");
        assert_eq!(replies[1].notice, "Ruled out: **Spirit Box**.\n\n");
        assert_eq!(replies[2].notice, "Noted: **Ghost Orb**. Ruled out: **Ultraviolet**.\n\n");
        // Nothing changed: nothing to announce.
        assert!(replies[3].notice.is_empty());
        assert!(replies[4].notice.is_empty());
        assert!(replies[5].notice.is_empty());
        // A "yes" to the clarifying question, which mentions undo.
        let replies = say(&mut progress, NOW, &["the ghost wrote in the book", "yes"]);
        assert!(replies[0].brief.as_ref().unwrap().lead.contains("\"Undo\""));
        assert_eq!(replies[1].brief.as_ref().unwrap().lead, "Noted: **Ghost Writing**.");
        let replies = say(&mut progress, NOW, &["ok new contract"]);
        let lead = &replies[0].brief.as_ref().unwrap().lead;
        assert!(lead.starts_with("Fresh start.") && lead.contains("\"undo\""), "{lead}");
    }

    #[test]
    fn undo_takes_back_the_last_change() {
        let stored = |progress: &Progress| (progress.evidence.confirmed.clone(), progress.evidence.ruled_out.clone());
        // After a store.
        let mut progress = Progress::default();
        let replies = say(&mut progress, NOW, &["we got freezing temps", "we have orbs", "undo"]);
        let brief = replies[2].brief.as_ref().unwrap();
        assert_eq!((brief.route, brief.lead.as_str()), ("undo", "Undone. Back to **Freezing Temperatures**."));
        assert_eq!(stored(&progress), (names(&["Freezing Temperatures"]), vec![]));
        // One step only.
        let replies = say(&mut progress, NOW, &["undo that"]);
        assert_eq!(replies[0].brief.as_ref().unwrap().lead, "Nothing to undo.");
        assert_eq!(stored(&progress), (names(&["Freezing Temperatures"]), vec![]));
        // After a rule-out, with a question in between.
        say(&mut progress, NOW, &["no spirit box", "how fast is the revenant", "Scratch that."]);
        assert_eq!(stored(&progress), (names(&["Freezing Temperatures"]), vec![]));
        // After a rule-out that moved something confirmed.
        say(&mut progress, NOW, &["no freezing"]);
        assert_eq!(stored(&progress), (vec![], names(&["Freezing Temperatures"])));
        say(&mut progress, NOW, &["that\u{2019}s wrong"]);
        assert_eq!(stored(&progress), (names(&["Freezing Temperatures"]), vec![]));
        // After a reset.
        let replies = say(&mut progress, NOW, &["we have orbs", "new contract", "take that back"]);
        assert!(replies[1].brief.as_ref().unwrap().lead.starts_with("Fresh start."));
        assert_eq!(
            replies[2].brief.as_ref().unwrap().lead,
            "Undone. Back to **Freezing Temperatures + Ghost Orb**."
        );
        assert_eq!(stored(&progress), (names(&["Freezing Temperatures", "Ghost Orb"]), vec![]));
        // After the first thing noted.
        let mut progress = Progress::default();
        let replies = say(&mut progress, NOW, &["we have orbs", "never mind that"]);
        assert_eq!(replies[1].brief.as_ref().unwrap().lead, "Undone. No evidence is noted now.");
        assert!(progress.is_empty());
        // Only a message that is the phrase and nothing else.
        for other in ["undo the door", "can I undo that?", "that's wrong about the demon", "don't undo", "never mind"] {
            assert!(!undoes(other), "{other}");
            let mut progress = Progress::default();
            say(&mut progress, NOW, &["we have orbs", other]);
            assert_eq!(progress.evidence.confirmed, names(&["Ghost Orb"]), "{other}");
        }
        // What is kept for undo is not written to disk.
        let mut progress = Progress::default();
        say(&mut progress, NOW, &["we have orbs", "no spirit box"]);
        assert!(!serde_json::to_string(&progress).unwrap().contains("previous"));
    }

    #[test]
    fn thats_wrong_undoes_only_straight_after_the_change() {
        for phrase in ["that's wrong", "That is wrong.", "never mind that"] {
            // Straight after the change, it is about the change.
            let mut progress = Progress::default();
            let replies = say(&mut progress, NOW, &["we got freezing temps", "we have orbs", phrase]);
            assert_eq!(replies[2].brief.as_ref().unwrap().route, "undo", "{phrase}");
            assert_eq!(progress.evidence.confirmed, names(&["Freezing Temperatures"]), "{phrase}");
            // A turn later it is about the coach's last answer: the model's
            // to deal with, and the evidence stays.
            let mut progress = Progress::default();
            let replies = say(
                &mut progress,
                NOW,
                &["we got freezing temps", "we have orbs", "how fast is the revenant", phrase],
            );
            assert!(replies[3].brief.is_none() && replies[3].notice.is_empty(), "{phrase}");
            assert_eq!(
                progress.evidence.confirmed,
                names(&["Freezing Temperatures", "Ghost Orb"]),
                "{phrase}"
            );
            // Saying it twice does not reach further back either.
            let replies = say(&mut progress, NOW, &["no spirit box", phrase, phrase]);
            assert_eq!(replies[1].brief.as_ref().unwrap().route, "undo", "{phrase}");
            assert!(replies[2].brief.is_none(), "{phrase}");
            assert_eq!(
                progress.evidence.confirmed,
                names(&["Freezing Temperatures", "Ghost Orb"]),
                "{phrase}"
            );
        }
        // The plain commands work however long ago the change was.
        for phrase in ["undo", "undo that", "scratch that"] {
            let mut progress = Progress::default();
            let replies = say(
                &mut progress,
                NOW,
                &["we got freezing temps", "we have orbs", "how fast is the revenant", phrase],
            );
            assert_eq!(replies[3].brief.as_ref().unwrap().route, "undo", "{phrase}");
            assert_eq!(progress.evidence.confirmed, names(&["Freezing Temperatures"]), "{phrase}");
        }
    }

    #[test]
    fn a_note_leaves_the_last_evidence_change_undoable() {
        let mut progress = Progress::default();
        let replies = say(
            &mut progress,
            NOW,
            &["we got freezing temps", "we have orbs", "we found the bone", "undo"],
        );
        assert_eq!(replies[2].brief.as_ref().unwrap().route, "note");
        assert_eq!(
            replies[3].brief.as_ref().unwrap().lead,
            "Undone. Back to **Freezing Temperatures**."
        );
        assert_eq!(progress.evidence.confirmed, names(&["Freezing Temperatures"]));
        // The remark was not what got undone.
        assert_eq!(progress.notes, vec!["we found the bone"]);

        // A remark is not a change "that's wrong" can be about.
        let mut progress = Progress::default();
        let replies = say(&mut progress, NOW, &["we have orbs", "we found the bone", "that's wrong"]);
        assert!(replies[2].brief.is_none());
        assert_eq!(progress.evidence.confirmed, names(&["Ghost Orb"]));
        assert_eq!(progress.notes, vec!["we found the bone"]);
    }

    #[test]
    fn a_note_taken_from_a_question_is_named() {
        let mut progress = Progress::default();
        let replies = say(
            &mut progress,
            NOW,
            &["we found the bone, what now?", "we found the bone, what now?"],
        );
        // The model answers the question, under a line naming what was kept.
        assert!(replies[0].brief.is_none());
        assert_eq!(replies[0].notice, "Noted for later: \"we found the bone\"\n\n");
        assert_eq!(progress.notes, vec!["we found the bone"]);
        // Nothing new was kept the second time.
        assert!(replies[1].notice.is_empty());
    }

    #[test]
    fn a_description_of_what_is_asked_about_is_not_a_note() {
        let mut progress = Progress::default();
        let replies = say(
            &mut progress,
            NOW,
            &["I found the ghost room and the ghost isn't doing anything when I'm standing \
               inside of it. What do you think that is?"],
        );
        assert!(replies[0].brief.is_none());
        assert!(replies[0].notice.is_empty());
        assert!(progress.notes.is_empty());
    }

    #[test]
    fn a_database_error_leaves_nothing_noted() {
        let dir = std::env::temp_dir().join(format!("spectre-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("kb.sqlite");
        let store = Store::open(&path).unwrap();
        let mut progress = Progress::default();
        respond_at(&store, &identification(), "we have orbs", &mut progress, NOW).unwrap();
        // The table lookup that follows a report now fails.
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("DROP TABLE facts")
            .unwrap();
        let failed = respond_at(&store, &identification(), "we got freezing temps", &mut progress, NOW + 1);
        assert!(failed.is_err());
        // The player was never shown "Noted: Freezing Temperatures", so it
        // is not noted, and what could be undone before still can be.
        assert_eq!(progress.evidence.confirmed, names(&["Ghost Orb"]));
        assert_eq!(progress.updated_at, NOW);
        let replies = say(&mut progress, NOW + 2, &["that's wrong"]);
        assert_eq!(
            replies[0].brief.as_ref().unwrap().lead,
            "Undone. No evidence is noted now."
        );
        drop(store);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn asking_about_old_evidence_is_not_the_players_answer() {
        let mut progress = saved();
        let replies = say(&mut progress, NOW, &["what could it be", "what could it be"]);
        // No table, so the model answers, and the evidence stays unconfirmed
        // however often the player asks.
        assert!(replies.iter().all(|reply| reply.brief.is_none()));
        assert!(progress.unconfirmed);

        // Once asked, the player's "yes" is what confirms it.
        assert!(!check_back(&identification(), &mut progress).is_empty());
        assert!(progress.unconfirmed);
        assert!(!check_back(&identification(), &mut progress).is_empty());
        let replies = say(&mut progress, NOW + 5, &["yeah still the same"]);
        assert_eq!(replies[0].brief.as_ref().unwrap().route, "kept");
        assert!(!progress.unconfirmed);
        assert_eq!(progress.evidence, saved().evidence);
        assert_eq!(progress.updated_at, NOW + 5);
    }

    #[test]
    fn age_limits_apply_on_every_message() {
        // Other questions do not keep old evidence alive.
        let mut progress = Progress::default();
        say(&mut progress, NOW, &["we got freezing temps"]);
        say(&mut progress, NOW + 600, &["how fast is the revenant"]);
        assert_eq!(progress.updated_at, NOW);

        // Twenty minutes without a word: asked about before it is relied on.
        say(&mut progress, NOW + 1200, &["how fast is the revenant"]);
        assert!(!progress.unconfirmed);
        say(&mut progress, NOW + 1200 + CHECK_BACK_AFTER_SECS + 1, &["how fast is the revenant"]);
        assert!(progress.unconfirmed);
        assert_eq!(progress.evidence.confirmed, names(&["Freezing Temperatures"]));

        // Six hours on, with the assistant open all along: forgotten, and said so.
        let replies = say(&mut progress, NOW + FORGET_AFTER_SECS + 1, &["we found ghost writing"]);
        assert!(replies[0].notice.contains("dropped the evidence noted before"));
        assert_eq!(progress.evidence.confirmed, names(&["Ghost Writing"]));
        assert!(!progress.unconfirmed);
    }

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
