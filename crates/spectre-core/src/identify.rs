//! Identification assistance: "I have EMF 5 and freezing but no orbs, what
//! could it be?" answered by table lookup rather than by the model's memory.
//!
//! The entity/trait table (ghost/evidence for Phasmophobia) is read from
//! facts extracted during wiki ingestion, so it follows the wiki. The lookup
//! result is handed to the model as one more numbered source.

use std::sync::OnceLock;

use anyhow::Result;
use regex::Regex;

use serde::{Deserialize, Serialize};

use crate::game::{Identification, Trait};
use crate::ingest::mediawiki::ENTITY_TRAITS;
use crate::kb::store::Store;

/// Traits a question says were seen, and traits it says were excluded.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Observation {
    pub confirmed: Vec<String>,
    pub ruled_out: Vec<String>,
}

impl Observation {
    pub fn mentions(&self) -> usize {
        self.confirmed.len() + self.ruled_out.len()
    }

    /// Adds what `newer` says. Where the two disagree about a trait, the
    /// newer word wins: the player found it after all, or took it back.
    pub fn merge(&mut self, newer: &Observation) {
        for name in &newer.confirmed {
            self.ruled_out.retain(|known| known != name);
            if !self.confirmed.contains(name) {
                self.confirmed.push(name.clone());
            }
        }
        for name in &newer.ruled_out {
            self.confirmed.retain(|known| known != name);
            if !self.ruled_out.contains(name) {
                self.ruled_out.push(name.clone());
            }
        }
    }
}

/// One row of the identification table.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub entity: String,
    /// Traits listed on the entity's page.
    pub traits: Vec<String>,
    /// Traits it shows besides those (see `always_shows` in the profile).
    pub extra: Vec<String>,
}

impl Entry {
    fn shows(&self, name: &String) -> bool {
        self.traits.contains(name) || self.extra.contains(name)
    }
}

#[derive(Debug, PartialEq)]
pub struct Candidate {
    pub entity: String,
    /// Traits this candidate has that have not been confirmed yet.
    pub remaining: Vec<String>,
}

/// A computed reply: what to show and where it came from.
pub struct Brief {
    /// The reply for the player as Markdown, computed, not generated.
    pub lead: String,
    /// The table the reply was read from, when it was read from one.
    pub source: Option<BriefSource>,
    /// Which kind of computed reply this is, for the trace.
    pub route: &'static str,
}

pub struct BriefSource {
    pub title: String,
    pub uri: String,
    pub retrieved_at: String,
}

fn negation() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"\b(?:(?:do not|don't|dont|does not|doesn't|did not|didn't|have not|haven't|has not|hasn't|not)(?: (?:have|got|get|find|found|see|seen|seeing))?|no|without|never|ruled out|rule out|rules out|excluding|except|negative for|negative on|isn't|is not|can't be|cannot be)\b",
        )
        .expect("valid pattern")
    })
}

fn affirmation() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"\b(?:have|has|got|found|see|saw|seen|confirmed|yes|with|there is|there's|getting)\b",
        )
        .expect("valid pattern")
    })
}

/// Byte offset of the first whole-word occurrence of `phrase` in `text`.
fn find_phrase(text: &str, phrase: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(found) = text[from..].find(phrase) {
        let start = from + found;
        let end = start + phrase.len();
        let before_ok = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let after_ok = text[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return Some(start);
        }
        from = end;
    }
    None
}

/// Whether the words leading up to a trait mention negate it.
///
/// Looks back to the start of the clause. A negation counts unless an
/// affirmation follows it ("no spirit box and we have orbs" confirms orbs).
fn is_negated(text: &str, mention_start: usize) -> bool {
    let mut window_start = mention_start.saturating_sub(40);
    while !text.is_char_boundary(window_start) {
        window_start += 1;
    }
    let mut window = &text[window_start..mention_start];
    for boundary in [",", ".", ";", "!", "?", " but ", " though ", " however "] {
        if let Some(at) = window.rfind(boundary) {
            window = &window[at + boundary.len()..];
        }
    }
    let Some(last_negation) = negation().find_iter(window).last() else {
        return false;
    };
    !affirmation().is_match(&window[last_negation.end()..])
}

/// Reads confirmed and excluded traits out of a spoken question.
pub fn observe(question: &str, traits: &[Trait]) -> Observation {
    let text = question.to_lowercase();
    let mut observation = Observation::default();
    for known in traits {
        // Longest alias first, so "ghost orbs" is matched before "orbs".
        let mut aliases: Vec<&str> = known.aliases.iter().map(String::as_str).collect();
        aliases.sort_by_key(|alias| std::cmp::Reverse(alias.len()));
        let Some(start) = aliases.iter().find_map(|alias| find_phrase(&text, alias)) else {
            continue;
        };
        if is_negated(&text, start) {
            observation.ruled_out.push(known.name.clone());
        } else {
            observation.confirmed.push(known.name.clone());
        }
    }
    observation
}

/// Entities that show every confirmed trait and none of the excluded ones.
pub fn candidates(table: &[Entry], observation: &Observation) -> Vec<Candidate> {
    table
        .iter()
        .filter(|entry| {
            observation.confirmed.iter().all(|seen| entry.shows(seen))
                && !observation
                    .ruled_out
                    .iter()
                    .any(|excluded| entry.shows(excluded))
        })
        .map(|entry| Candidate {
            entity: entry.entity.clone(),
            remaining: entry
                .traits
                .iter()
                .chain(&entry.extra)
                .filter(|have| !observation.confirmed.contains(have))
                .cloned()
                .collect(),
        })
        .collect()
}

/// Whether the player is asking to have the entity narrowed down.
///
/// `said` is what this message mentions and `known` everything noted so
/// far, this message included. The table answers only questions it can
/// answer: anything that brings a new situation goes to the model instead,
/// so this errs towards saying no.
pub(crate) fn wants_identification(
    question: &str,
    said: &Observation,
    known: &Observation,
    entity_noun: &str,
) -> bool {
    static ASKING: OnceLock<Regex> = OnceLock::new();
    static GUESSING: OnceLock<Regex> = OnceLock::new();
    static NEXT: OnceLock<Regex> = OnceLock::new();
    static QUERY: OnceLock<Regex> = OnceLock::new();
    let asking = ASKING.get_or_init(|| {
        Regex::new(r"(?i)\b(which|what|could|can it be|narrow|possib\w*|options|left|identify|is it|candidates?)\b")
            .expect("valid pattern")
    });
    let guessing = GUESSING.get_or_init(|| {
        Regex::new(r"(?i)\b((could|can|might|would) (it|that|this) be|(it|that|this) (could|might) be|what is it|what's it|which one|narrow|possib\w*|options|candidates?)\b")
            .expect("valid pattern")
    });
    // Asking where things stand, with nothing new to report.
    let next = NEXT.get_or_init(|| {
        Regex::new(r"(?i)\b(what (should|do|can) (i|we) (test|check|look|try)\w*|(test|check|look|try)\w*( for)? next|what('s| is) next|what('s| is) left|(what|which)\b.* still (fit|left|possible)|narrow it down)\b")
            .expect("valid pattern")
    });
    // A question about something, as opposed to a report of evidence.
    let query = QUERY.get_or_init(|| {
        Regex::new(r"(?i)^\W*(how|why|where|when|does|do|is|are|can|should|will|what does|what is|what's)\b")
            .expect("valid pattern")
    });
    let asks = guessing.is_match(question)
        || (asking.is_match(question) && question.to_lowercase().contains(entity_noun));
    match said.mentions() {
        // A long message with no evidence in it is describing something
        // new, which the table knows nothing about.
        0 => {
            known.mentions() > 0
                && (next.is_match(question) || guessing.is_match(question))
                && question.split_whitespace().count() <= 12
        }
        // One trait: a report ("we got freezing temps") or a request to
        // narrow, but not a question about the trait itself.
        1 => asks || next.is_match(question) || !query.is_match(question),
        _ => true,
    }
}

/// Whether the player is starting over, so earlier evidence no longer counts.
pub fn starts_over(question: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN
        .get_or_init(|| {
            Regex::new(r"(?i)\b(new (game|round|contract|investigation|match|map)|(zero|no) evidence|different (ghost|game|contract|map)|start(ing)? over|reset|next (contract|round|game|ghost))\b")
                .expect("valid pattern")
        })
        .is_match(question)
}

/// The identification table stored in a knowledge base.
pub fn table(store: &Store, identification: &Identification) -> Result<Vec<Entry>> {
    let mut table = Vec::new();
    for (entity, value, _) in store.facts(ENTITY_TRAITS)? {
        let extra = identification
            .always_shows
            .iter()
            .filter(|rule| rule.entity == entity)
            .map(|rule| rule.trait_name.clone())
            .collect();
        table.push(Entry {
            traits: serde_json::from_str(&value)?,
            entity,
            extra,
        });
    }
    Ok(table)
}

/// "EMF Level 5 + Freezing Temperatures, no Ghost Orb".
fn seen(observation: &Observation) -> String {
    let mut seen = observation.confirmed.join(" + ");
    if !observation.ruled_out.is_empty() {
        if !seen.is_empty() {
            seen.push_str(", ");
        }
        seen.push_str(&format!("no {}", observation.ruled_out.join(" or ")));
    }
    seen
}

/// "A, B and C".
fn listed<S: AsRef<str>>(items: &[S]) -> String {
    match items {
        [] => String::new(),
        [only] => only.as_ref().to_string(),
        [rest @ .., last] => {
            let rest: Vec<&str> = rest.iter().map(AsRef::as_ref).collect();
            format!("{} and {}", rest.join(", "), last.as_ref())
        }
    }
}

/// The shortlist for the player, as Markdown.
fn lead(
    identification: &Identification,
    observation: &Observation,
    matches: &[Candidate],
) -> String {
    let entity = &identification.entity_noun;
    let seen = seen(observation);
    let next_shown = next_check(identification, observation, matches)
        .map(|next| next.markdown())
        .unwrap_or_default();
    match matches {
        [] => format!("No {entity} fits **{seen}**, so one of those is probably off. Worth re-checking them [1]."),
        [only] if only.remaining.is_empty() => {
            format!("Nice work: with **{seen}** it can only be **{}** [1].", only.entity)
        }
        [only] => format!(
            "With **{seen}** it can only be **{}** [1]. Grab {} if you want to lock it in.",
            only.entity,
            only.remaining.join(" + ")
        ),
        // Too many to show what each still needs: names only, three across.
        many if many.len() > 8 => {
            let mut text = format!(
                "{} {entity}s still fit **{seen}** [1].\n\n| | | |\n|---|---|---|\n",
                many.len()
            );
            for row in many.chunks(3) {
                let mut cells: Vec<&str> = row.iter().map(|candidate| candidate.entity.as_str()).collect();
                cells.resize(3, "");
                text.push_str(&format!("| {} |\n", cells.join(" | ")));
            }
            text.push_str(&next_shown);
            text.trim_end().to_string()
        }
        many => {
            let (noun, evidence) = (capitalised(entity), &identification.trait_noun);
            let mut text = format!(
                "{} {entity}s still fit **{seen}** [1]:\n\n| {noun} | Still needs ({evidence}) |\n|---|---|\n",
                many.len()
            );
            for candidate in many {
                let remaining =
                    if candidate.remaining.is_empty() { "nothing".to_string() } else { candidate.remaining.join(" + ") };
                text.push_str(&format!("| **{}** | {remaining} |\n", candidate.entity));
            }
            text.push_str(&next_shown);
            text.trim_end().to_string()
        }
    }
}

/// The trait to test next.
struct NextCheck {
    name: String,
    /// How many of the `total` candidates show it.
    showing: usize,
    total: usize,
    /// The candidate, when exactly one shows it.
    only: Option<String>,
}

impl NextCheck {
    fn markdown(&self) -> String {
        match &self.only {
            Some(only) => format!("\n**Next:** check for **{}**. Only **{only}** shows it.", self.name),
            None => format!(
                "\n**Next:** check for **{}**. {} of these show it and {} don't, so either way you cut the list down.",
                self.name,
                self.showing,
                self.total - self.showing
            ),
        }
    }
}

/// The trait to test next: the untested one that comes closest to cutting
/// the shortlist in half, so either result rules out as much as possible.
/// `None` when no untested trait tells the candidates apart.
fn next_check(
    identification: &Identification,
    observation: &Observation,
    matches: &[Candidate],
) -> Option<NextCheck> {
    let total = matches.len();
    let (name, showing) = identification
        .traits
        .iter()
        .map(|known| &known.name)
        .filter(|name| {
            !observation.confirmed.contains(name) && !observation.ruled_out.contains(name)
        })
        .map(|name| {
            (
                name,
                matches
                    .iter()
                    .filter(|candidate| candidate.remaining.contains(name))
                    .count(),
            )
        })
        .filter(|(_, showing)| *showing > 0 && *showing < total)
        .min_by_key(|(_, showing)| (2 * showing).abs_diff(total))?;
    let only = (showing == 1)
        .then(|| {
            matches
                .iter()
                .find(|candidate| candidate.remaining.contains(name))
        })
        .flatten()
        .map(|candidate| candidate.entity.clone());
    Some(NextCheck {
        name: name.clone(),
        showing,
        total,
        only,
    })
}

fn capitalised(word: &str) -> String {
    let mut letters = word.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

/// Where the table was read from: the wiki as a whole, not one arbitrary
/// entity page. `None` when no table has been imported.
fn table_source(store: &Store, identification: &Identification) -> Result<Option<BriefSource>> {
    let facts = store.facts(ENTITY_TRAITS)?;
    let Some((_, _, first)) = facts.first() else {
        return Ok(None);
    };
    let uri = first
        .uri
        .rsplit_once('/')
        .map(|(root, _)| root.to_string())
        .unwrap_or_else(|| first.uri.clone());
    Ok(Some(BriefSource {
        title: format!(
            "{} {} table (from wiki infoboxes)",
            identification.entity_noun, identification.trait_noun
        ),
        uri,
        retrieved_at: first.retrieved_at.clone(),
    }))
}

/// Where the investigation stands: every trait ticked, struck out or still
/// to test, what fits, and what to check next.
pub fn checklist(
    store: &Store,
    identification: &Identification,
    noted: &Observation,
) -> Result<Option<Brief>> {
    let Some(source) = table_source(store, identification)? else {
        return Ok(None);
    };
    let (entity, evidence) = (&identification.entity_noun, &identification.trait_noun);
    if noted.mentions() == 0 {
        let text = format!(
            "Nothing noted yet for this {entity}. Tell me what {evidence} you find and I'll keep track."
        );
        return Ok(Some(Brief {
            lead: text,
            source: None,
            route: "checklist",
        }));
    }
    let mut text = format!("Here's where you're at [1]:\n\n");
    let mut untested = Vec::new();
    for known in &identification.traits {
        if noted.confirmed.contains(&known.name) {
            text.push_str(&format!("- [x] **{}**\n", known.name));
        } else if noted.ruled_out.contains(&known.name) {
            text.push_str(&format!("- [ ] ~~{}~~ (ruled out)\n", known.name));
        } else {
            text.push_str(&format!("- [ ] {}\n", known.name));
            untested.push(known.name.as_str());
        }
    }
    let matches = candidates(&table(store, identification)?, noted);
    let names: Vec<&str> = matches
        .iter()
        .map(|candidate| candidate.entity.as_str())
        .collect();
    let fits = match names.len() {
        0 => format!("No {entity} fits that, so one of them is probably off."),
        1 => format!("Only **{}** fits.", names[0]),
        count if count > 8 => format!("{count} {entity}s still fit."),
        count => format!("{count} {entity}s still fit: {}.", listed(&names)),
    };
    text.push_str(&format!("\n{fits}"));
    let next = next_check(identification, noted, &matches);
    if let Some(next) = &next {
        text.push_str(&format!("\n{}", next.markdown()));
    }

    Ok(Some(Brief {
        lead: text,
        source: Some(source),
        route: "checklist",
    }))
}

/// What the player has reported so far and what still fits it, in a
/// sentence or two for the model. `None` when nothing has been reported.
pub fn summary(
    store: &Store,
    identification: &Identification,
    noted: &Observation,
) -> Result<Option<String>> {
    if noted.mentions() == 0 {
        return Ok(None);
    }
    let (entity, evidence) = (&identification.entity_noun, &identification.trait_noun);
    let mut text = String::new();
    if !noted.confirmed.is_empty() {
        text.push_str(&format!(
            "Confirmed {evidence}: {}. ",
            noted.confirmed.join(", ")
        ));
    }
    if !noted.ruled_out.is_empty() {
        text.push_str(&format!("Ruled out: {}. ", noted.ruled_out.join(", ")));
    }
    let fits = candidates(&table(store, identification)?, noted);
    if !fits.is_empty() {
        let names: Vec<&str> = fits
            .iter()
            .map(|candidate| candidate.entity.as_str())
            .collect();
        text.push_str(&format!(
            "The only {entity}s that fit that {evidence}: {}.",
            names.join(", ")
        ));
    }
    Ok(Some(text.trim_end().to_string()))
}

/// Builds the lookup brief for a question, when the question is asking to
/// narrow down an entity from traits and a table is available.
///
/// `noted` is the evidence from earlier in the conversation. What this
/// question adds is merged into it, so "we got freezing" followed later by
/// "and orbs too" narrows on both.
pub fn brief(
    store: &Store,
    identification: &Identification,
    question: &str,
    noted: &mut Observation,
) -> Result<Option<Brief>> {
    if starts_over(question) {
        *noted = Observation::default();
    }
    let said = observe(question, &identification.traits);
    noted.merge(&said);
    if !wants_identification(question, &said, noted, &identification.entity_noun) {
        return Ok(None);
    }
    let observation = noted.clone();
    let Some(source) = table_source(store, identification)? else {
        return Ok(None);
    };
    let matches = candidates(&table(store, identification)?, &observation);
    let lead = lead(identification, &observation, &matches);
    Ok(Some(Brief {
        lead,
        source: Some(source),
        route: "evidence table",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::GameProfile;

    fn traits() -> Vec<Trait> {
        GameProfile::parse(include_str!("../../../games/phasmophobia.toml"))
            .unwrap()
            .identification
            .unwrap()
            .traits
    }

    fn observed(question: &str) -> (Vec<String>, Vec<String>) {
        let observation = observe(question, &traits());
        (observation.confirmed, observation.ruled_out)
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn reads_confirmed_and_excluded_evidence() {
        assert_eq!(
            observed("I have EMF 5 and freezing temps but no ghost orbs, what ghost could it be?"),
            (
                names(&["EMF Level 5", "Freezing Temperatures"]),
                names(&["Ghost Orb"])
            )
        );
        assert_eq!(
            observed("we don't have spirit box, got fingerprints and dots"),
            (
                names(&["D.O.T.S. Projector", "Ultraviolet"]),
                names(&["Spirit Box"])
            )
        );
        assert_eq!(
            observed("no spirit box and we have ghost orbs"),
            (names(&["Ghost Orb"]), names(&["Spirit Box"]))
        );
        assert_eq!(
            observed("ruled out writing. Freezing confirmed"),
            (names(&["Freezing Temperatures"]), names(&["Ghost Writing"]))
        );
    }

    #[test]
    fn aliases_match_whole_words_only() {
        // "uv" inside "manoeuvre" and "orb" inside "absorb" are not evidence.
        assert_eq!(
            observed("does it absorb sound when I manoeuvre"),
            (vec![], vec![])
        );
    }

    fn entry(entity: &str, traits: &[&str], extra: &[&str]) -> Entry {
        Entry {
            entity: entity.into(),
            traits: names(traits),
            extra: names(extra),
        }
    }

    fn sample_table() -> Vec<Entry> {
        vec![
            entry("Alpha", &["EMF Level 5", "Ghost Orb", "Spirit Box"], &[]),
            entry(
                "Beta",
                &["EMF Level 5", "Freezing Temperatures", "Ultraviolet"],
                &[],
            ),
            entry(
                "Gamma",
                &["EMF Level 5", "Freezing Temperatures", "Ghost Orb"],
                &[],
            ),
            entry(
                "Mimic",
                &["Freezing Temperatures", "Spirit Box", "Ultraviolet"],
                &["Ghost Orb"],
            ),
        ]
    }

    #[test]
    fn filters_the_table() {
        let observation = Observation {
            confirmed: names(&["EMF Level 5", "Freezing Temperatures"]),
            ruled_out: names(&["Ghost Orb"]),
        };
        assert_eq!(
            candidates(&sample_table(), &observation),
            vec![Candidate {
                entity: "Beta".into(),
                remaining: names(&["Ultraviolet"])
            }]
        );
    }

    #[test]
    fn always_shown_traits_count_both_ways() {
        let with_orbs = Observation {
            confirmed: names(&["Ghost Orb", "Freezing Temperatures", "Ultraviolet"]),
            ruled_out: vec![],
        };
        let fits: Vec<String> = candidates(&sample_table(), &with_orbs)
            .into_iter()
            .map(|c| c.entity)
            .collect();
        assert_eq!(fits, names(&["Mimic"]));

        let without_orbs = Observation {
            confirmed: names(&["Freezing Temperatures"]),
            ruled_out: names(&["Ghost Orb"]),
        };
        let fits: Vec<String> = candidates(&sample_table(), &without_orbs)
            .into_iter()
            .map(|c| c.entity)
            .collect();
        assert_eq!(fits, names(&["Beta"]));
    }

    #[test]
    fn lead_sentence_lists_every_candidate() {
        let identification = GameProfile::parse(include_str!("../../../games/phasmophobia.toml"))
            .unwrap()
            .identification
            .unwrap();
        let observation = Observation {
            confirmed: names(&["EMF Level 5"]),
            ruled_out: names(&["Ghost Orb"]),
        };
        let matches = candidates(&sample_table(), &observation);
        assert_eq!(
            lead(&identification, &observation, &matches),
            "With **EMF Level 5, no Ghost Orb** it can only be **Beta** [1]. Grab Freezing Temperatures + Ultraviolet if you want to lock it in."
        );
        let nothing = Observation {
            confirmed: names(&["Ghost Writing"]),
            ruled_out: vec![],
        };
        assert_eq!(
            lead(&identification, &nothing, &candidates(&sample_table(), &nothing)),
            "No ghost fits **Ghost Writing**, so one of those is probably off. Worth re-checking them [1]."
        );
    }

    #[test]
    fn only_steps_in_for_identification_questions() {
        let traits = traits();
        let wants = |question: &str| {
            let said = observe(question, &traits);
            wants_identification(question, &said, &said, "ghost")
        };
        assert!(wants("emf 5 and orbs"));
        assert!(wants("which ghost has no spirit box"));
        assert!(!wants("how does the spirit box work"));
        assert!(!wants("how fast is the revenant"));
    }

    #[test]
    fn evidence_adds_up_across_the_conversation() {
        let traits = traits();
        let mut noted = Observation::default();
        let first = observe("we got freezing temps", &traits);
        noted.merge(&first);
        // Reporting evidence is answered with where that leaves things.
        assert!(wants_identification(
            "we got freezing temps",
            &first,
            &noted,
            "ghost"
        ));
        assert!(wants_identification(
            "what could it be",
            &Observation::default(),
            &noted,
            "ghost"
        ));
        assert!(wants_identification(
            "What should I test for?",
            &Observation::default(),
            &noted,
            "ghost"
        ));
        // A new situation is not a request to see the same table again.
        let zero = "We're now playing Zero Evidence and we're in the ghost room but the ghost doesn't seem to be showing itself or doing any kind of events at all. What do you think it might be?";
        assert!(starts_over(zero));
        assert!(!wants_identification(
            zero,
            &Observation::default(),
            &noted,
            "ghost"
        ));
        assert!(!wants_identification(
            "The ghost keeps slamming doors, which ghost does that?",
            &Observation::default(),
            &noted,
            "ghost"
        ));
        assert!(!wants_identification(
            "how does salt work",
            &Observation::default(),
            &noted,
            "ghost"
        ));

        let second = observe("and ghost orbs too", &traits);
        noted.merge(&second);
        assert!(wants_identification(
            "and ghost orbs too",
            &second,
            &noted,
            "ghost"
        ));
        assert_eq!(
            noted.confirmed,
            names(&["Freezing Temperatures", "Ghost Orb"])
        );

        // Taking something back moves it, rather than listing it twice.
        noted.merge(&observe("actually no ghost orbs", &traits));
        assert_eq!(
            (noted.confirmed.clone(), noted.ruled_out.clone()),
            (names(&["Freezing Temperatures"]), names(&["Ghost Orb"]))
        );
        assert!(starts_over("ok new contract") && !starts_over("is this a new ghost type"));
    }
}
