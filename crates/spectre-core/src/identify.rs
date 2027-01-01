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

fn pattern(cell: &'static OnceLock<Regex>, source: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(source).expect("valid pattern"))
}

fn negation() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"\b(?:(?:do not|don't|dont|does not|doesn't|did not|didn't|have not|haven't|has not|hasn't|had not|hadn't|ain't|aint|can not|cannot|can't|cant|could not|couldn't|not)(?: (?:have|had|got|get|getting|find|found|see|saw|seen|seeing|confirmed))?|never(?: (?:have|had|got|get|find|found|see|saw|seen))?|no sign of|no one|nobody|none of us|not a single|no|none|neither|zero|nothing (?:on|from|for|with)|ruled out|rule out|rules out|excluding|negative for|negative on|isn't|is not|aren't|are not|wasn't|was not|weren't|were not)\b",
    )
}

/// Words that report a trait when they lead up to its name. "With" only
/// counts inside a question that asks for a lookup ("which ghost goes with
/// freezing"): in a statement it is as likely to be about carrying a tool.
fn affirmation(lookup: bool) -> &'static Regex {
    static STATED: OnceLock<Regex> = OnceLock::new();
    static LOOKED_UP: OnceLock<Regex> = OnceLock::new();
    const STATED_WORDS: &str = "have|has|had|got|found|see|saw|seen|seeing|confirmed|yes|there is|there's|there are|there were|there was|getting|picked up|spotted|caught";
    if lookup {
        pattern(&LOOKED_UP, &format!(r"\b(?:{STATED_WORDS}|with|shows|show|gives|give)\b"))
    } else {
        pattern(&STATED, &format!(r"\b(?:{STATED_WORDS})\b"))
    }
}

/// Words straight after a trait's name that say it was not found: "the
/// spirit box isn't responding", "freezing is ruled out". Anchored to the
/// name, so a negative about something else further on does not count.
fn negative_result() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"^\W*(?:(?:is|was|are|were|has|have|been|still|just|definitely|evidence)\s+)*(?:negative|nothing|none|nope|ruled out|crossed off|off the table|failed|(?:a )?no (?:response|answer|reaction|reply|luck|go|dice|good|show|result|results)|(?:isn't|is not|aren't|are not|wasn't|was not|won't|will not|doesn't|does not|didn't|did not|not|never)\s+(?:been\s+)?(?:responding|responded|respond|working|worked|work|answering|answered|answer|showing|showed|show|happening|reacting|reacted|react|talking|doing anything|do anything|giving anything|give anything|going off|go off|triggering|triggered|trigger|it|a thing))\b",
    )
}

/// "We tried the spirit box and got nothing."
fn came_up_empty() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"^\W*(?:(?:and|but)\s+)?(?:(?:we|it|i|that|just|still)\s+)*(?:got|gave|gives|get|found|heard|saw|had|shows|showed)\s+(?:us\s+|me\s+)?(?:nothing|none|no response|no answer|no reaction|no reply)\b",
    )
}

/// Words straight after a trait's name that say it was found: "freezing
/// confirmed", "the spirit box answered".
fn positive_result() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"^\W*(?:(?:is|was|are|were|has|have|been|just|definitely|evidence)\s+)*(?:confirmed|positive|a yes|showed up|came up|came through|responded|responding|response|answered|answering|replied|talked|spoke|went off)\b",
    )
}

/// Wording that names a trait without reporting it: something still wanted,
/// guessed at, supposed or not yet tested.
fn pending() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"\b(?:need|needs|needed|want|wants|wanted|hope|hoping|hopefully|assume|assuming|suppose|supposing|say|wonder|wondering|imagine|pretend|expect|expecting|waiting|looking for|look for|check(?:ed|ing)?|test(?:ed|ing)?|try|trying|maybe|might|may|think|thought|guess|probably|possibly|sure|unsure|whether|going|gonna|about to|unless|until|once|when|whenever|if|in case|should|would|could|supposed|let's|lets|yet|missing|lack|lacking|doubt|doubtful|unlikely|hardly|barely|almost|nearly|supposedly|wish|wishing|always|usually|normally|typically|generally|sometimes|often|every|each|says|said|told|either|without|except)\b",
    )
}

/// Said after the name, these leave it still to find: "no orbs yet",
/// "orbs are the only thing missing", "we still have orbs to find".
fn outstanding() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"\b(?:yet|missing|lacking|to (?:find|get|check|test)|to go)\b",
    )
}

/// Said straight after the name, these make it a guess or a line of
/// reasoning: "we have orbs I think", "no orbs means it's not a mimic".
fn hedged() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"\b(?:maybe|perhaps|probably|possibly|i think|i guess|i believe|i hope|hopefully|not sure|apparently|supposedly|or something|or whatever)\b|^\W*(?:means|mean|meaning|would|will|makes|make|rules|rule)\b",
    )
}

/// "Orbs, none", "fingerprints, nothing yet": the result comes after a
/// comma, in a part of its own.
fn result_follows() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"^\W*(?:none|nothing|nope|no|nah|negative|not really|not)(?:\W+(?:yet|so far|at all|though|sadly|still))*\W*$",
    )
}

/// "Last game", "yesterday": about another ghost than the one being
/// investigated now.
fn another_game() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"\b(?:(?:last|previous|earlier|other|prior) (?:game|round|contract|match|time|ghost|investigation|night|run|map|one)|that (?:game|round|contract|match|time|one)|yesterday|the other day)\b",
    )
}

/// Whether the words leading up to "have" or "has" name someone other than
/// the players or the ghost in front of them: "a mimic has orbs" and
/// "demons have freezing" are facts about a ghost type, not a result. A
/// name that is not known ("Mike has orbs") is not taken on trust either.
fn foreign_subject(lead: &str) -> bool {
    const PASSED_OVER: [&str; 26] = [
        "just", "also", "already", "still", "definitely", "really", "now", "only", "both", "all",
        "do", "did", "does", "actually", "currently", "so", "far", "and", "then", "too", "ok",
        "okay", "yeah", "yes", "well", "think",
    ];
    const OWN: [&str; 28] = [
        "we", "i", "they", "he", "she", "it", "we've", "i've", "they've", "it's",
        "he's", "she's", "one", "everyone", "everybody", "someone", "somebody", "team", "teammate",
        "teammates", "friend", "buddy", "partner", "guys", "us", "there", "that", "this",
    ];
    let mut lead = words(lead);
    while lead.last().is_some_and(|word| PASSED_OVER.contains(word)) {
        lead.pop();
    }
    match lead.as_slice() {
        [] => false,
        // "The ghost has freezing", though not "a ghost" or "which ghost".
        [.., determiner, "ghost"] => !["the", "this", "our", "that"].contains(determiner),
        [.., last] => !OWN.contains(last),
    }
}

/// How a part of a message opens when it asks about something.
fn opener() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"^\W*(?:(?:so|ok|okay|and|hey|um|uh|well|wait|also|then|now|spectre|coach)\W+)*(?:how|why|where|when|who|which|what|what's|whats|does|do|did|is|are|was|were|can|could|should|would|will|have (?:we|i|you)|tell me|explain)\s",
    )
}

/// "We have", "I just found": the player saying what they have.
fn own_report() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"\b(?:we|i)(?:'ve| have| do| did| just| also| already| still| only| definitely| don't| didn't| haven't| do not| did not| have not)* (?:have|had|got|found|saw|see|seen|confirmed|ruled out)\b",
    )
}

/// "Could it be a Mare", "what is it", "is it a Demon": asking for the
/// entity outright.
fn naming() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"\b(?:(?:could|can|might|would) (?:it|that|this) be|(?:it|that|this) (?:could|might) be|what is it|what's it|which one|is (?:it|this|that) (?:a|an|the))\b",
    )
}

fn number() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"\b(?:\d+|zero|one|two|three|four|five|six|seven|eight|nine|ten)\b",
    )
}

fn number_value(word: &str) -> Option<u32> {
    const WORDS: [&str; 11] = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ];
    word.parse().ok().or_else(|| {
        WORDS
            .iter()
            .position(|known| *known == word)
            .map(|at| at as u32)
    })
}

/// Lower case, with the apostrophes speech-to-text likes straightened.
fn normalised(message: &str) -> String {
    static IT_IS: OnceLock<Regex> = OnceLock::new();
    let text = message.to_lowercase().replace(['\u{2019}', '\u{2018}'], "'");
    // "It is freezing" reads as "it's freezing" does.
    pattern(&IT_IS, r"\bit is\b").replace_all(&text, "it's").into_owned()
}

fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|word| !word.is_empty())
        .collect()
}

/// One stretch of a message that is read by itself: the words between
/// punctuation marks or either side of a "but".
struct Clause {
    start: usize,
    end: usize,
    /// Where the comma-separated part it belongs to starts.
    part_start: usize,
    /// The sentence it belongs to.
    sentence: (usize, usize),
    /// Its part asks about something instead of saying something.
    asked: bool,
    /// Its sentence is a question, whichever part does the asking.
    question: bool,
}

/// Whether a part of a message opens the way a question does.
fn opens_question(part: &str) -> bool {
    static TELLING: OnceLock<Regex> = OnceLock::new();
    // "When we walked in there were orbs" tells of something.
    let telling = pattern(
        &TELLING,
        r"^\W*(?:(?:so|ok|okay|and|hey|um|uh|well|wait|also|then|now|spectre|coach)\W+)*when (?:we|i|they|you|he|she|it|the|my|our)\b",
    );
    if telling.is_match(part) {
        return false;
    }
    opener()
        .find(part)
        // "Do not have orbs" opens like a question and is not one.
        .is_some_and(|found| !part[found.end()..].trim_start().starts_with("not "))
}

/// Splits lower-case text into clauses. Punctuation inside a `protected`
/// range (a trait's name, such as "d.o.t.s. projector") does not split.
fn clauses(text: &str, protected: &[(usize, usize)]) -> Vec<Clause> {
    static TURN: OnceLock<Regex> = OnceLock::new();
    // A new subject after "and" starts a clause of its own: "no spirit box
    // and we have orbs", "we have freezing and the ghost isn't hunting".
    let turn = pattern(
        &TURN,
        r"\b(?:but|though|however|although|so|because|and (?:we|i|it|there|they|then|the ghost))\b",
    );
    let mut found = Vec::new();
    // The comma-separated parts of the sentence being read.
    let mut sentence: Vec<(usize, usize)> = Vec::new();
    let mut close = |sentence: &mut Vec<(usize, usize)>, marked: bool| {
        sentence.retain(|(start, end)| !text[*start..*end].trim().is_empty());
        let (Some(first), Some(last)) = (sentence.first(), sentence.last()) else {
            return;
        };
        let whole = (first.0, last.1);
        let question = marked
            || sentence
                .iter()
                .any(|(start, end)| opens_question(&text[*start..*end]));
        let last = sentence.len() - 1;
        for (position, (start, end)) in sentence.drain(..).enumerate() {
            let part = &text[start..end];
            // The part a question mark closes asks, whatever its words:
            // "we have orbs?".
            let asked = opens_question(part) || (marked && position == last);
            let mut from = start;
            for split in turn.find_iter(part) {
                let at = start + split.start();
                // "So far" is one phrase, not a turn in the sentence.
                if protected.iter().any(|(a, b)| (*a..*b).contains(&at))
                    || (split.as_str() == "so" && part[split.end()..].starts_with(" far"))
                {
                    continue;
                }
                found.push(Clause {
                    start: from,
                    end: at,
                    part_start: start,
                    sentence: whole,
                    asked,
                    question,
                });
                // "And we have": the subject stays with what follows.
                from = if split.as_str().starts_with("and ") {
                    at + "and".len()
                } else {
                    start + split.end()
                };
            }
            found.push(Clause {
                start: from,
                end,
                part_start: start,
                sentence: whole,
                asked,
                question,
            });
        }
    };
    let mut start = 0;
    for (at, mark) in text.char_indices() {
        let after = at + mark.len_utf8();
        let spaced = text[after..].chars().next().is_none_or(char::is_whitespace);
        let ends_sentence = matches!(mark, '!' | '?' | ';') || (mark == '.' && spaced);
        if !(ends_sentence || (mark == ',' && spaced))
            || protected
                .iter()
                .any(|(from, to)| (*from..*to).contains(&at))
        {
            continue;
        }
        sentence.push((start, at));
        start = after;
        if ends_sentence {
            close(&mut sentence, mark == '?');
        }
    }
    sentence.push((start, text.len()));
    close(&mut sentence, false);
    found
}

/// Whole-word occurrences of `phrase` in `text`, as byte ranges.
fn find_phrases(text: &str, phrase: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    if phrase.is_empty() {
        return found;
    }
    let mut from = 0;
    while let Some(offset) = text[from..].find(phrase) {
        let start = from + offset;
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
            found.push((start, end));
        }
        from = end;
    }
    found
}

/// Words for a thing the player carries. An alias that ends in one names
/// the tool and not what it finds ("emf reader", "the book"), and so does a
/// mention followed by one ("uv light"): holding a tool is not a result.
const EQUIPMENT: [&str; 13] = [
    "reader", "book", "light", "lamp", "torch", "flashlight", "meter", "thermometer", "camera",
    "pen", "tool", "box", "projector",
];

/// Short names that are the tool when said with an article: "the uv" is
/// the torch, where "uv" alone is what it showed.
const HELD_WITH_ARTICLE: [&str; 1] = ["uv"];

/// Whether the trait itself goes by the name of its tool ("Spirit Box").
fn named_for_its_tool(name: &str) -> bool {
    words(&name.to_lowercase())
        .last()
        .is_some_and(|last| EQUIPMENT.contains(last))
}

/// Whether an alias names the tool where the trait's own name does not.
fn names_the_tool(alias: &str, name: &str) -> bool {
    let name = name.to_lowercase();
    alias.starts_with("the ")
        || words(alias).last().is_some_and(|last| {
            EQUIPMENT.contains(last) && words(&name).last() != Some(last)
        })
}

/// One place a message names a trait.
struct Mention {
    /// Index into the trait list.
    known: usize,
    start: usize,
    end: usize,
    /// The words used name the tool, not the evidence: "emf reader".
    tool: bool,
    /// The words used leave out the level the trait needs: "emf" for
    /// "EMF Level 5".
    bare: bool,
}

/// Every place the text names a trait, in order. Where aliases overlap the
/// longest wins, so "ghost orbs" is matched before "orbs".
fn mentions(text: &str, traits: &[Trait]) -> Vec<Mention> {
    let mut found: Vec<Mention> = Vec::new();
    for (known, named) in traits.iter().enumerate() {
        let level = number().is_match(&named.name.to_lowercase());
        for alias in &named.aliases {
            let alias = alias.to_lowercase();
            let tool = names_the_tool(&alias, &named.name);
            let bare = level && !number().is_match(&alias);
            for (start, end) in find_phrases(text, &alias) {
                found.push(Mention {
                    known,
                    start,
                    end,
                    tool,
                    bare,
                });
            }
        }
    }
    found.sort_by_key(|mention| (mention.start, std::cmp::Reverse(mention.end)));
    let mut kept: Vec<Mention> = Vec::new();
    for mention in found {
        if kept.last().is_none_or(|last| mention.start >= last.end) {
            kept.push(mention);
        }
    }
    kept
}

/// How one mention of a trait reads.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Polarity {
    Seen,
    Absent,
    /// Named, without saying whether it was found.
    Unclear,
}

/// Words that carry no meaning of their own in a list of evidence: "and
/// ghost orbs too", "ok so emf 5 and freezing", "we have some orbs".
const FILLERS: [&str; 31] = [
    "and", "or", "nor", "also", "too", "plus", "ok", "okay", "so", "then", "now", "actually", "just",
    "as", "well", "yes", "yeah", "oh", "it's", "its", "definitely", "the", "a", "an", "some",
    "any", "both", "our", "evidence", "of", "for",
];

/// Words a negation reaches across to the name: "can't see any orbs",
/// "don't really have orbs", "haven't confirmed spirit box".
const GOVERNED: [&str; 24] = [
    "have", "has", "had", "got", "get", "getting", "find", "found", "see", "saw", "seen",
    "seeing", "confirmed", "really", "even", "exactly", "quite", "been", "ever", "still", "at",
    "all", "did", "'s",
];

/// Whether a negation that ends at `from` reaches the name at `to`: only
/// verbs and articles may stand between ("can't see any orbs"), not a new
/// start ("no it's freezing"). Spent on an earlier name, it carries on
/// over "or" and nothing else: "no orbs or freezing" denies both, "no orbs
/// just freezing" does not.
fn reaches(text: &str, from: usize, to: usize, names: &[(usize, usize)]) -> bool {
    const ARTICLES: [&str; 9] = ["any", "the", "a", "an", "some", "of", "our", "more", "real"];
    let inside: Vec<&(usize, usize)> = names
        .iter()
        .filter(|(start, end)| from <= *start && *end <= to)
        .collect();
    let first = inside.first().map_or(to, |name| name.0);
    let direct = words(&text[from..first])
        .iter()
        .all(|word| GOVERNED.contains(word) || ARTICLES.contains(word));
    let carried = inside.windows(2).map(|pair| (pair[0].1, pair[1].0))
        .chain(inside.last().map(|last| (last.1, to)))
        .all(|(start, end)| {
            let link = words(&text[start..end]);
            link.iter().any(|word| ["or", "nor"].contains(word))
                && link.iter().all(|word| ["or", "nor", "any", "the"].contains(word))
        });
    direct && carried
}

/// Whether `text[from..to]` holds nothing but trait names, filler words and
/// the `other` words allowed.
fn only_fillers(text: &str, from: usize, to: usize, names: &[(usize, usize)], other: &[&str]) -> bool {
    let mut rest = text[from..to].to_string();
    for (start, end) in names.iter().rev() {
        if from <= *start && *end <= to {
            rest.replace_range(start - from..end - from, " ");
        }
    }
    words(&rest).into_iter().all(|word| {
        FILLERS.contains(&word) || other.contains(&word) || number().is_match(word)
    })
}

/// "In the kitchen", "on the door": where it was seen.
fn location() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"^\W*(?:(?:in|on|at|by|near|inside|around|behind|under|above|next to|all over) (?:the |a |this |that |our |my )?(?:\w+)(?: \w+)?|upstairs|downstairs|outside|here|everywhere)\W*$",
    )
}

/// Every word a clause may hold, besides trait names, numbers and a place,
/// and still be understood whole. A clause with any other word in it is
/// not stored from: what the word does to the meaning is not known.
const KNOWN: &[&str] = &[
    // Joining and padding.
    "and", "or", "nor", "also", "too", "plus", "ok", "okay", "so", "then", "now", "actually",
    "just", "as", "well", "yes", "yeah", "yep", "yup", "oh", "definitely", "the", "a", "an",
    "some", "any", "both", "our", "my", "evidence", "of", "for", "really", "even", "exactly", "quite", "ever",
    "still", "anymore", "anywhere", "already", "finally", "here", "upstairs", "downstairs",
    "outside", "everywhere", "again", "all", "at", "to", "only", "though", "sadly", "more", "else", "far",
    // The players and the ghost in front of them.
    "we", "i", "it", "they", "he", "she", "we're", "i'm", "we've", "i've", "they've", "it's",
    "he's", "she's", "there", "there's", "that", "teammate", "team", "us", "nobody", "one",
    "one's", "everyone", "someone", "friend", "buddy", "partner", "teammates", "guys",
    // Reporting.
    "have", "has", "had", "got", "get", "getting", "find", "found", "see", "saw", "seen",
    "seeing", "confirmed", "spotted", "caught", "is", "are", "was", "were", "been", "did", "do",
    "does", "can", "hit", "reached", "went", "level", "tried",
    // Denying.
    "not", "no", "never", "none", "neither", "zero", "nothing", "don't", "dont", "doesn't",
    "didn't", "haven't", "hasn't", "hadn't", "ain't", "aint", "can't", "cant", "cannot",
    "couldn't", "isn't", "aren't", "wasn't", "weren't", "ruled", "rule", "rules", "out",
    "excluding", "negative", "sign",
];

const PLACED: [&str; 10] = ["in", "on", "at", "by", "near", "inside", "around", "behind", "under", "above"];

/// Set phrases that say nothing about the evidence either way.
fn idiom() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"\b(?:nothing else|nothing more|no problem|no idea(?: what else)?|not long ago|so far|at all|right now|looks like|picked up)\b",
    )
}

/// A request to narrow it down, run on after a report with no comma: "we
/// have emf 5 and freezing what could it be".
fn closing_question() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    pattern(
        &PATTERN,
        r"\b(?:so )?(?:(?:what|which)(?: ghost| one)? (?:could|can|might|would|is) (?:it|that|this)(?: be)?|what(?:'s| is) it|what (?:now|next)|(?:what|which) ghost(?: is (?:it|that))?|what(?:'s| is) left)\W*$",
    )
}

/// What is left of a clause once the trait names, the result wording
/// straight after them, a closing question and the set phrases are taken
/// out.
fn remainder(text: &str, clause: &Clause, names: &[(usize, usize)]) -> String {
    let inside: Vec<&(usize, usize)> = names
        .iter()
        .filter(|(start, end)| clause.start <= *start && *end <= clause.end)
        .collect();
    let mut rest = text[clause.start..clause.end].to_string();
    for (position, (start, end)) in inside.iter().enumerate().rev() {
        let upto = inside.get(position + 1).map_or(clause.end, |next| next.0);
        let after = &text[*end..upto];
        let result = [negative_result(), came_up_empty(), positive_result()]
            .iter()
            .filter_map(|pattern| pattern.find(after))
            .map(|found| found.end())
            .max()
            .unwrap_or(0);
        rest.replace_range(start - clause.start..end + result - clause.start, " ");
    }
    let rest = closing_question().replace(&rest, " ");
    idiom().replace_all(&rest, " ").into_owned()
}

/// The words naming a place that open `rest`, which follows "in", "on" and
/// the like: "the kitchen", "the light switch". A word or two that could
/// be a place, and not one that changes the meaning. Returns how many
/// words the place takes, its article included, and the place itself.
fn place<'a>(rest: &[&'a str]) -> (usize, Vec<&'a str>) {
    // "In the last house", "in the first game": about another game.
    // Nor is where a tool is kept ("uv in the van"), nor a tag ("right").
    const ELSEWHEN: [&str; 20] = [
        "last", "first", "previous", "other", "next", "earlier", "prior", "another", "different",
        "van", "truck", "hand", "hands", "bag", "backpack", "pocket", "inventory", "right",
        "correct", "there",
    ];
    let named = |word: &&&str| {
        !KNOWN.contains(word)
            && !PLACED.contains(word)
            && !ELSEWHEN.contains(word)
            && !pending().is_match(word)
    };
    let article = rest
        .first()
        .is_some_and(|next| ["the", "a", "this", "that", "our", "my"].contains(next));
    let from = usize::from(article);
    let limit = if article { 2 } else { 1 };
    let taken = rest[from..].iter().take(limit).take_while(named).count();
    (from + taken, rest[from..from + taken].to_vec())
}

/// Whether a clause says where: "in the kitchen", "on this door",
/// "upstairs". The ghost room does not count: evidence missing there is
/// missing. Anywhere else, "no orbs in the basement" is a remark about one
/// room made while looking for the ghost, and rules nothing out.
fn in_one_room(text: &str, clause: &Clause, names: &[(usize, usize)]) -> bool {
    let rest = remainder(text, clause, names);
    let rest = words(&rest);
    rest.iter().enumerate().any(|(at, word)| {
        if ["upstairs", "downstairs", "outside", "here"].contains(word) {
            return true;
        }
        if !PLACED.contains(word) {
            return false;
        }
        let (_, place) = place(&rest[at + 1..]);
        !place.is_empty() && !matches!(place.as_slice(), ["ghost" | "ghost's", "room"])
    })
}

/// Whether every word of a clause is understood: trait names, the result
/// wording straight after them, `KNOWN` words, numbers and a place.
fn understood(text: &str, clause: &Clause, names: &[(usize, usize)]) -> bool {
    let rest = remainder(text, clause, names);
    let rest = words(&rest);
    let mut at = 0;
    while at < rest.len() {
        let word = rest[at];
        at += 1;
        if PLACED.contains(&word) {
            at += place(&rest[at..]).0;
        } else if word == "ghost" {
            // "The ghost has orbs", not "a ghost" or "which ghost".
            if !(at >= 2 && ["the", "this", "our"].contains(&rest[at - 2])) {
                return false;
            }
        } else if !KNOWN.contains(&word) && !number().is_match(word) {
            return false;
        }
    }
    true
}

/// What a clause that names no trait does to the ones named beside it.
#[derive(PartialEq)]
enum Aside {
    /// About something else, or only asking: "the ghost isn't hunting",
    /// "what could it be?".
    Apart,
    /// A result with no name: "no response", "ruled out", "nothing yet".
    /// It belongs to the name before it. True when still to find.
    Empty(bool),
    /// "It was just dust": takes a sighting back.
    Dust,
    /// "Wait", "actually no", "sorry": takes back what came before it, and
    /// says nothing about what comes after.
    TakenBack,
    /// Anything else. What it does to the report is not known.
    Unknown,
}

fn aside(text: &str, clause: &Clause) -> Aside {
    static APART: OnceLock<Regex> = OnceLock::new();
    static DUST: OnceLock<Regex> = OnceLock::new();
    const SMALL_TALK: [&str; 22] = [
        "ok", "okay", "yes", "yeah", "thanks", "right", "alright", "hey", "spectre", "coach",
        "guys", "um", "uh", "oh", "well", "so", "nice", "good", "great", "cool", "awesome",
        "perfect",
    ];
    const TAKING_BACK: [&str; 6] = ["no", "nope", "nah", "wait", "actually", "sorry"];
    let apart = pattern(
        &APART,
        r"^\W*(?:(?:and|but) )?(?:nothing (?:else|more)\b|no (?:problem|idea)\b|it(?: just| still| also)?(?: never| isn't| is not| hasn't| doesn't| didn't| won't)?(?: been)? (?:hunt|hunts|hunting|hunted)\b|it's (?:not )?(?:a|an|the) \w+|it (?:isn't|can't be|cannot be|could be|might be|must be) (?:a|an|the) \w+)",
    );
    let dust = pattern(
        &DUST,
        r"^\W*(?:it|it's|that|that's|they|those)(?: was| were| is| are)?(?: just| only| probably)* (?:dust|snow|a bug|nothing|a glitch|my breath|a reflection)\b",
    );
    let part = &text[clause.start..clause.end];
    let said = words(part);
    if said.is_empty() {
        return Aside::Apart;
    }
    if clause.asked {
        let refers = said.iter().any(|word| ["it", "that", "they", "those", "them"].contains(word));
        return if refers && !naming().is_match(part) && !closing_question().is_match(part) {
            Aside::Unknown
        } else {
            Aside::Apart
        };
    }
    // Before `apart`, which would take "it's a reflection" for a guess at
    // the ghost.
    if dust.is_match(part) {
        return Aside::Dust;
    }
    if apart.is_match(part) || naming().is_match(part) || closing_question().is_match(part) {
        return Aside::Apart;
    }
    let trails = |from: usize| {
        words(&part[from..]).iter().all(|word| {
            ["yet", "so", "far", "at", "all", "though", "sadly", "still", "either", "again"].contains(word)
        })
    };
    let empty = result_follows().is_match(part)
        || negative_result().find(part).is_some_and(|found| trails(found.end()))
        || came_up_empty().find(part).is_some_and(|found| trails(found.end()));
    if empty {
        // "Not really" takes a report back without saying what is true.
        return Aside::Empty(outstanding().is_match(part) || said.contains(&"really"));
    }
    if said.iter().all(|word| SMALL_TALK.contains(word)) {
        return Aside::Apart;
    }
    if said.iter().all(|word| SMALL_TALK.contains(word) || TAKING_BACK.contains(word)) {
        return Aside::TakenBack;
    }
    Aside::Unknown
}

/// The last word on a mention the wording made out as seen or absent: it
/// stands only when the whole sentence around it is understood. A word
/// that is not known, or a clause beside it that could be taking it back,
/// makes it unclear, so nothing is stored and the player is asked.
fn settled(
    polarity: Polarity,
    text: &str,
    at: usize,
    clauses: &[Clause],
    names: &[(usize, usize)],
) -> Polarity {
    if polarity == Polarity::Unclear {
        return polarity;
    }
    let clause = &clauses[at];
    if !understood(text, clause, names) {
        return Polarity::Unclear;
    }
    let named = |clause: &Clause| {
        names
            .iter()
            .any(|(start, end)| clause.start <= *start && *end <= clause.end)
    };
    for earlier in &clauses[..at] {
        if earlier.sentence == clause.sentence
            && !named(earlier)
            // "Orbs, no wait, not orbs": what is taken back came before.
            && !matches!(aside(text, earlier), Aside::Apart | Aside::Empty(false) | Aside::TakenBack)
        {
            return Polarity::Unclear;
        }
    }
    let mut polarity = polarity;
    // Past this sentence only the one straight after counts, and it counts
    // as the rest of this one does: speech-to-text picks the full stop.
    // "Spirit box. No response.", "Fingerprints. Haven't seen any."
    let following = clauses[at + 1..]
        .iter()
        .map(|later| later.sentence)
        .find(|sentence| *sentence != clause.sentence);
    for (offset, later) in clauses[at + 1..].iter().enumerate() {
        let same = later.sentence == clause.sentence;
        if !same && Some(later.sentence) != following {
            break;
        }
        if named(later) {
            if same {
                continue;
            }
            break;
        }
        // No other name stands between the two.
        let attached = clauses[at + 1..at + 1 + offset].iter().all(|between| !named(between));
        match aside(text, later) {
            Aside::Apart => {}
            Aside::Empty(open) if attached => {
                if open {
                    return Polarity::Unclear;
                }
                polarity = Polarity::Absent;
            }
            Aside::Empty(_) => return Polarity::Unclear,
            Aside::Dust => {
                if polarity == Polarity::Seen {
                    return Polarity::Unclear;
                }
            }
            Aside::TakenBack | Aside::Unknown => return Polarity::Unclear,
        }
    }
    polarity
}

/// What a message says about the traits, worked out before anything saved
/// is touched.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Reading {
    /// What the message reports: safe to store.
    pub said: Observation,
    /// What a question asks to have looked up ("which ghost has freezing
    /// and orbs?"). Good for answering that one question and never stored:
    /// a question is not a report.
    pub asked: Observation,
    /// Traits it names in a statement without saying whether they were
    /// found. Never stored: the player is asked instead.
    pub unclear: Vec<String>,
}

impl Reading {
    /// Everything the message puts forward, reported or only asked about.
    pub fn put_forward(&self) -> Observation {
        let mut all = self.said.clone();
        all.merge(&self.asked);
        all
    }
}

/// What leads up to a mention says about it.
#[derive(PartialEq)]
enum Cue {
    None,
    Affirmed,
    /// "I have the spirit box": said of a trait named for its tool, this
    /// is as likely to be about carrying it.
    Held,
    Negated,
    /// A negation is there and it is not plain what it covers.
    Muddled,
}

/// The message as the grammar reads it: lower-case words, each trait named
/// in it as `<n>` (its place in the trait list), a tool or a level that is
/// not the trait's as `<x>`, each run of punctuation as `|` and a question
/// mark as `?`.
fn canonical(text: &str, found: &[Mention], traits: &[Trait]) -> String {
    static LEVEL: OnceLock<Regex> = OnceLock::new();
    let level = pattern(
        &LEVEL,
        r"^\s*(?:(?:level|at|hit|reached|is at|went to)\s+)?(\d+|zero|one|two|three|four|five|six|seven|eight|nine|ten)\b",
    );
    fn plain(out: &mut String, piece: &str) {
        for c in piece.chars() {
            match c {
                ',' | '.' | ';' | '!' | ':' => out.push_str(" | "),
                '?' => out.push_str(" ? "),
                c if c.is_alphanumeric() || c == '\'' => out.push(c),
                _ => out.push(' '),
            }
        }
    }
    let mut out = String::new();
    let mut at = 0;
    for mention in found {
        plain(&mut out, &text[at..mention.start]);
        at = mention.end;
        let mut names_it = !mention.tool;
        if mention.bare {
            // "Emf hit 5" is the trait. "Emf", "emf 3" are not.
            names_it = false;
            if let Some(reading) = level.captures(&text[at..]) {
                let wanted = number()
                    .find(&traits[mention.known].name.to_lowercase())
                    .and_then(|level| number_value(level.as_str()));
                names_it = !mention.tool && number_value(&reading[1]) == wanted;
                at += reading[0].len();
            }
        }
        if names_it {
            out.push_str(&format!(" <{}> ", mention.known));
        } else {
            out.push_str(" <x> ");
        }
    }
    plain(&mut out, &text[at..]);
    let mut tokens: Vec<&str> = Vec::new();
    for token in out.split_whitespace() {
        if token == "|" && tokens.last().is_none_or(|last| *last == "|") {
            continue;
        }
        tokens.push(token);
    }
    while tokens.last() == Some(&"|") {
        tokens.pop();
    }
    tokens.join(" ")
}

/// Small talk that may close a report or a reset without changing it.
const CLOSING_TALK: &str = "nice|thanks|thank you|cool|great|good|awesome|perfect|sweet|let's go|guys";

/// The kinds of report clause the grammar knows.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// A verb or a result word says it: "we have orbs", "orbs confirmed".
    Stated,
    /// A list of names and nothing else: "emf 5 and orbs".
    Bare,
    /// The denial comes first: "no orbs", "we don't have freezing".
    Denied,
    /// The denial comes after: "orbs, none", "spirit box no response".
    CameUpEmpty,
}

struct Form {
    pattern: Regex,
    kind: Kind,
}

/// Every report clause there is, each anchored at both ends. A clause that
/// fits none of them is not a report, and a message with such a clause in
/// it writes nothing.
fn forms() -> &'static [Form] {
    static FORMS: OnceLock<Vec<Form>> = OnceLock::new();
    FORMS.get_or_init(|| {
        let t = r"<\d+>";
        // Who may report: the player and their team. Not "they", "you",
        // "it", a ghost's name or anybody else's.
        let who = "(?:we|i|we've|i've|we're|i'm|he|she|he's|she's|my (?:teammate|friend|partner|buddy))";
        let subject = format!("{who}(?: (?:have|has|do|did|just|also|already|definitely|finally|still|actually|really))*");
        let verb = "(?:have|has|had|got|get|found|find|saw|see|seen|seeing|getting|spotted|caught|picked up|confirmed)";
        let article = "(?:(?:a|an|the|some) )?";
        let join = r"(?:(?: \|)?(?: (?:and|plus|also))? )";
        let list = format!("{article}{t}(?:{join}{article}{t})*");
        let bare_list = format!("(?:(?:a|an|some) )?{t}(?:{join}(?:(?:a|an|some) )?{t})*");
        let denied_article = "(?:(?:any|the|a|an|some|more) )?";
        let denied_list = format!("{denied_article}{t}(?: (?:or|nor) {denied_article}{t})*");
        // Where it was seen. The words after the article are checked in
        // `place_fits`.
        let place = "(?: (?:(?:in|on|at|by|near|inside) (?:the|this|that|our|my) (?P<p1>[a-z']+)(?: (?P<p2>[a-z']+))?|in here|in there|upstairs|downstairs|outside))?";
        // A denial holds for the ghost only when no room is named, or the
        // room is the ghost's.
        let denied_place = "(?: (?:in the ghost room|in the ghost's room|anywhere))?";
        let tail = "(?: (?:so far|at all|anymore|too|as well|already|now|again|finally|guys|anywhere|though|sadly))*";
        let negator = "(?:(?:don't|dont|do not|didn't|did not|haven't|have not|hadn't|ain't|aint|can't|cant|cannot|couldn't|never|not)(?: really)?(?: (?:have|had|got|get|getting|find|found|see|seen|seeing|did get))?)";
        let being = "(?: (?:is|are|was|were|just|still|definitely))*";
        let empty = "(?:ruled out|no response|no answer|none|nothing|negative|no|nope|isn't responding|is not responding|not responding|isn't answering|is not answering|didn't respond|didn't answer)";
        let sources = [
            // "We have orbs", "got freezing in the bedroom".
            (Kind::Stated, format!("(?:{subject} )?{verb} {list}(?: response)?{place}{tail}")),
            // "There are orbs", "it's freezing".
            (Kind::Stated, format!("(?:there's|there is|there are|there were|there was|it's) {list}{place}{tail}")),
            // "Orbs confirmed", "the spirit box answered", "freezing, yes".
            (Kind::Stated, format!(r"{list}(?: \|)?{being} (?:confirmed|found|responded|answered|yes|positive|showed up|went off|came through)(?: (?:too|as well|now|finally))*")),
            // "Emf 5 and orbs", "ghost orbs in the kitchen".
            (Kind::Bare, format!("{bare_list}{place}{tail}")),
            // "We don't have orbs", "no we didn't get orbs", "not seeing any fingerprints".
            (Kind::Denied, format!(r"(?:no(?: \|)? )?(?:{subject} )?{negator} {denied_list}{denied_place}{tail}")),
            // "Nobody has seen orbs".
            (Kind::Denied, format!("(?:nobody|no one|no one's|none of us)(?: has| have)? (?:seen|found|got|saw) {denied_list}{denied_place}{tail}")),
            // "No orbs", "we have no orbs", "we got nothing on orbs", "ruled out writing".
            (Kind::Denied, format!("(?:(?:still|there are|there's|there is|there were|{subject}|{who} got) )?(?:no|zero|nothing on|nothing from|negative on|negative for|no sign of|ruled out) {denied_list}{denied_place}{tail}")),
            (Kind::Denied, format!("neither {denied_article}{t} nor {denied_article}{t}")),
            // "There aren't any orbs".
            (Kind::Denied, format!("there (?:aren't|are not|weren't|isn't|haven't been|hasn't been) {denied_list}{denied_place}{tail}")),
            // "It's not freezing", "that wasn't orbs".
            (Kind::Denied, format!("(?:it's not|it isn't|it wasn't|that's not|that isn't|that wasn't) {denied_list}{denied_place}{tail}")),
            // "Orbs, none", "spirit box no response", "freezing is ruled out".
            (Kind::CameUpEmpty, format!(r"{list}(?: \|)?{being} {empty}(?: (?:so far|at all))*{denied_place}")),
            // "We tried the spirit box and got nothing".
            (Kind::CameUpEmpty, format!("{who} tried {list} and got (?:nothing|no response)")),
            // "Got spirit box but no response".
            (Kind::CameUpEmpty, format!(r"(?:(?:{subject} )?(?:got|tried|have) )?{list}(?: \|)? but (?:got )?(?:no response|nothing)")),
        ];
        sources
            .into_iter()
            .map(|(kind, source)| Form {
                pattern: Regex::new(&format!("^(?:{source})$")).expect("valid pattern"),
                kind,
            })
            .collect()
    })
}

/// Whether the words a clause gives as a place could be one.
fn place_fits(found: &regex::Captures) -> bool {
    ["p1", "p2"].iter().all(|name| {
        found.name(name).is_none_or(|word| {
            let word = [word.as_str()];
            place(&word).0 == 1
        })
    })
}

/// Every way `rest` splits into report clauses, each as (trait, seen).
/// `before` is the kind of the clause it follows.
fn parses(rest: &str, before: Option<Kind>) -> Vec<Vec<(usize, bool)>> {
    static BREAK: OnceLock<Regex> = OnceLock::new();
    static CLOSING: OnceLock<Regex> = OnceLock::new();
    static NAMED: OnceLock<Regex> = OnceLock::new();
    let between = pattern(&BREAK, r"^(?: \|(?: (?:and|but|also|plus|then))?| (?:and|but|also|plus|then)) ");
    // One closing: small talk, or a request to narrow it down.
    let closing = pattern(
        &CLOSING,
        &format!(
            r"^(?: \|)?(?: (?:and|so))? (?:{CLOSING_TALK}|(?:(?:what|which)(?: ghost| one)? (?:could|can|might|would|is) (?:it|that|this)(?: be)?|what(?:'s| is) it|what (?:now|next)|(?:what|which) ghost(?: is (?:it|that))?|what(?:'s| is) (?:left|next)|what do (?:we|i) need(?: next)?|what should (?:we|i) (?:check|test|look for|do|try)(?: for)?(?: next)?|what does that leave|what are (?:the|our) options)(?: \?)?)$"
        ),
    );
    let named = pattern(&NAMED, r"<(\d+)>");
    let mut found = Vec::new();
    let cuts = rest
        .char_indices()
        .filter(|(_, c)| *c == ' ')
        .map(|(at, _)| at)
        .chain([rest.len()]);
    for cut in cuts {
        let (clause, tail) = rest.split_at(cut);
        for form in forms() {
            // A bare list straight after a denial could be either: "no
            // orbs, freezing". So could one after "now" or "then", which
            // may be about what to do next.
            if form.kind == Kind::Bare && matches!(before, Some(Kind::Denied | Kind::Bare)) {
                continue;
            }
            let Some(matched) = form.pattern.captures(clause) else {
                continue;
            };
            if !place_fits(&matched) {
                continue;
            }
            let seen = matches!(form.kind, Kind::Stated | Kind::Bare);
            let here: Vec<(usize, bool)> = named
                .captures_iter(clause)
                .filter_map(|name| name[1].parse().ok())
                .map(|known| (known, seen))
                .collect();
            if tail.is_empty() || closing.is_match(tail) {
                found.push(here.clone());
            }
            if let Some(gap) = between.find(tail) {
                for mut rest in parses(&tail[gap.end()..], Some(form.kind)) {
                    let mut all = here.clone();
                    all.append(&mut rest);
                    found.push(all);
                }
            }
        }
    }
    found
}

/// What a message reports, when the whole of it is a report and nothing
/// else. This alone decides whether evidence is written.
///
/// The message is: lead-in words, then one or more report clauses (see
/// `forms`) with a comma, full stop, "and", "but", "also", "plus" or
/// "then" between them, then at most one closing (see `parses`). Anything
/// else in it, a question mark outside the closing, a trait given both
/// ways, or a second way to read it that says something different, and it
/// reports nothing.
fn report(text: &str, found: &[Mention], traits: &[Trait]) -> Option<Observation> {
    static LEAD: OnceLock<Regex> = OnceLock::new();
    let lead = pattern(
        &LEAD,
        r"^(?:(?:ok|okay|so far|so|alright|right|hey|well|yeah|yes|yep|oh|um|uh|and|also|actually|spectre|coach|guys|looks like)(?: \|)? )*(?P<soon>(?:now|then) )?",
    );
    let message = canonical(text, found, traits);
    if message.split(' ').count() > 40 {
        return None;
    }
    let opening = lead.captures(&message)?;
    // "Now spirit box" may be about what to do next: treated as a bare
    // list after another one is, which is to say not at all.
    let before = opening.name("soon").map(|_| Kind::Bare);
    let mut read: Option<Observation> = None;
    for parse in parses(&message[opening[0].len()..], before) {
        let mut observation = Observation::default();
        for (known, seen) in parse {
            let name = traits.get(known)?.name.clone();
            let (list, other) = if seen {
                (&mut observation.confirmed, &observation.ruled_out)
            } else {
                (&mut observation.ruled_out, &observation.confirmed)
            };
            if other.contains(&name) {
                return None;
            }
            if !list.contains(&name) {
                list.push(name);
            }
        }
        observation.confirmed.sort();
        observation.ruled_out.sort();
        if read.as_ref().is_some_and(|earlier| *earlier != observation) {
            return None;
        }
        read = Some(observation);
    }
    read.filter(|observation| observation.mentions() > 0)
}

/// Reads what a message reports about the traits.
///
/// Evidence is reported only by a message that is a report from its first
/// word to its last (see `report`), and only when reading it mention by
/// mention (see `heard`) comes to the same: that reading knows a tool from
/// its result, a level from a lower one and evidence still to find from
/// evidence found. Where the two differ, or the message is anything more
/// than a report, what it names is unclear and the player is asked. What a
/// question asks to have looked up is looked up and never stored.
pub fn read(message: &str, identification: &Identification) -> Reading {
    let traits = &identification.traits;
    let text = normalised(message);
    let found = mentions(&text, traits);
    let heard = heard(message, identification);
    let sorted = |observation: &Observation| {
        let mut sorted = observation.clone();
        sorted.confirmed.sort();
        sorted.ruled_out.sort();
        sorted
    };
    let agreed = heard.unclear.is_empty()
        && report(&text, &found, traits).is_some_and(|report| report == sorted(&heard.said));
    if agreed {
        return heard;
    }
    // "No orbs, where is the breaker?": the report is not stored, and is
    // not lost either.
    let before = reported_before_question(&text, &found, traits).unwrap_or_default();
    let unclear = traits
        .iter()
        .map(|known| &known.name)
        .filter(|name| {
            heard.unclear.contains(name)
                || heard.said.confirmed.contains(name)
                || heard.said.ruled_out.contains(name)
                || before.confirmed.contains(name)
                || before.ruled_out.contains(name)
        })
        .cloned()
        .collect();
    Reading {
        said: Observation::default(),
        asked: heard.asked,
        unclear,
    }
}

/// What a message reports ahead of a question about something else: "we
/// have freezing, where do we put the spirit box?". `None` when the words
/// before the first part that asks are not a report from first to last.
fn reported_before_question(text: &str, found: &[Mention], traits: &[Trait]) -> Option<Observation> {
    let ranges: Vec<(usize, usize)> = found.iter().map(|m| (m.start, m.end)).collect();
    let cut = clauses(text, &ranges)
        .iter()
        .find(|clause| clause.asked)?
        .part_start;
    let before = mentions(&text[..cut], traits);
    report(&text[..cut], &before, traits)
}

/// Reads a message mention by mention.
///
/// Every mention is judged in its own clause, by the words before and after
/// it, and the last mention of a trait wins. Only a statement reports:
/// what a question names is at most looked up. Wording that names a trait
/// without a result ("the spirit box is acting weird", "I have the uv
/// light") reports nothing. This does not decide what is stored: `read`
/// does, and uses it to say no.
fn heard(message: &str, identification: &Identification) -> Reading {
    let traits = &identification.traits;
    let noun = identification.entity_noun.to_lowercase();
    let text = normalised(message);
    let found = mentions(&text, traits);
    let ranges: Vec<(usize, usize)> = found.iter().map(|m| (m.start, m.end)).collect();
    let clauses = clauses(&text, &ranges);
    // (trait, how it reads, whether it is only asked about)
    let mut judged: Vec<(usize, Polarity, bool)> = Vec::new();
    for (position, mention) in found.iter().enumerate() {
        let Some(clause_at) = clauses
            .iter()
            .position(|clause| clause.start <= mention.start && mention.end <= clause.end)
        else {
            continue;
        };
        let clause = &clauses[clause_at];
        let next = found
            .get(position + 1)
            .map(|next| next.start)
            .filter(|start| *start < clause.end);
        let before = &text[clause.start..mention.start];
        let mut after = &text[mention.end..next.unwrap_or(clause.end)];
        let is_tool = |position: usize| {
            let named = &found[position];
            let upto = found.get(position + 1).map_or(text.len(), |next| next.start);
            named.tool || words(&text[named.end..upto]).first().is_some_and(|word| EQUIPMENT.contains(word))
        };
        if is_tool(position) {
            // "The ghost wrote in the book": the ghost did something with
            // the tool, which is worth asking about.
            let mut around = text[clause.start..clause.end].to_string();
            around.replace_range(mention.start - clause.start..mention.end - clause.start, " ");
            if !clause.question && words(&around).contains(&"ghost") {
                judged.push((mention.known, Polarity::Unclear, false));
            }
            continue;
        }
        // "I've got the uv", "I can't find the uv": said with an article,
        // the short name is the torch being held, not what it showed.
        let article_before = words(before)
            .last()
            .is_some_and(|word| ["the", "my", "our", "a", "this", "that"].contains(word));
        if article_before && HELD_WITH_ARTICLE.contains(&&text[mention.start..mention.end]) {
            if !clause.question {
                judged.push((mention.known, Polarity::Unclear, false));
            }
            continue;
        }
        // "I've got spirit box and the emf reader": a list of tools.
        let tool_listed = (0..found.len()).any(|other| {
            clause.start <= found[other].start && found[other].end <= clause.end && is_tool(other)
        });
        // "We had orbs last game", "last round, we got spirit box": about
        // another ghost, so it says nothing about this one.
        let opening = &text[clause.sentence.0..clause.start];
        if another_game().is_match(&text[clause.start..clause.end])
            || (words(opening).len() <= 4 && another_game().is_match(opening))
        {
            continue;
        }

        // A trait that is a level ("EMF Level 5") is reported only with
        // that level: "emf 2" or "emf only goes up to 3" says nothing
        // either way, since a ghost that reaches 5 also reads lower.
        let mut bare = mention.bare;
        // What the words between the name and its level make of it: "emf
        // never hit 5", "emf might hit 5".
        let mut level_says = None;
        if bare {
            if let Some(reading) = number().find(after) {
                let between = &after[..reading.start()];
                if pending().is_match(between) {
                    level_says = Some(Polarity::Unclear);
                } else if negation().is_match(between) {
                    level_says = Some(Polarity::Absent);
                }
                let level = number()
                    .find(&traits[mention.known].name.to_lowercase())
                    .and_then(|level| number_value(level.as_str()));
                if number_value(reading.as_str()) != level {
                    continue;
                }
                after = &after[reading.end()..];
                bare = false;
            }
        }
        let after_start = next.unwrap_or(clause.end) - after.len();
        let tool_named = named_for_its_tool(&traits[mention.known].name);

        // The cue nearest the name decides, and only when nothing but other
        // evidence stands between them: "we found the bone and the spirit
        // box is acting up" does not report the spirit box. A negation
        // governs a later "have" or "see" in its clause ("I can't see any
        // orbs") unless it was spent on another trait first ("no spirit
        // box and orbs confirmed").
        let affirmation = affirmation(clause.question);
        let last_negation = negation().find_iter(before).last();
        let negation_end = last_negation.map_or(0, |found| found.end());
        let last_affirmation = affirmation
            .find_iter(before)
            .filter(|found| found.start() >= negation_end)
            .last();
        let near_affirmation = last_affirmation.filter(|found| {
            only_fillers(&text, clause.start + found.end(), mention.start, &ranges, &[])
        });
        let mut cue = match (last_negation, near_affirmation) {
            (None, None) => Cue::None,
            (Some(_), Some(affirmed))
                if !ranges.iter().any(|(start, end)| {
                    clause.start + negation_end <= *start
                        && *end <= clause.start + affirmed.start()
                }) =>
            {
                if reaches(&text, clause.start + negation_end, mention.start, &ranges) {
                    Cue::Negated
                } else {
                    Cue::Muddled
                }
            }
            (_, Some(affirmed)) => {
                let article = words(&before[affirmed.end()..])
                    .last()
                    .is_some_and(|word| ["the", "my", "our", "a", "an", "this", "that"].contains(&word));
                // "I see the spirit box", "got spirit box in my hand".
                let placed = words(after).first().is_some_and(|word| {
                    [
                        "in", "on", "at", "by", "near", "inside", "upstairs", "downstairs",
                        "outside", "here", "with", "ready", "set", "setup", "down", "running",
                        "going", "placed", "up", "out", "each",
                    ]
                    .contains(word)
                });
                if tool_named && (article || placed) {
                    Cue::Held
                } else {
                    Cue::Affirmed
                }
            }
            (Some(_), None) => {
                if reaches(&text, clause.start + negation_end, mention.start, &ranges) {
                    Cue::Negated
                } else {
                    Cue::Muddled
                }
            }
        };
        if cue != Cue::None && !clause.question {
            static HAVING: OnceLock<Regex> = OnceLock::new();
            let having = pattern(
                &HAVING,
                r"\b(?:have|has|had|haven't|hasn't|hadn't|don't|dont|doesn't|do not|does not|never)\b",
            );
            let cue_start = last_negation
                .map(|found| found.start())
                .into_iter()
                .chain(near_affirmation.map(|found| found.start()))
                .min()
                .unwrap_or(before.len());
            // "A mimic has no orbs": the "has" stands before the cue.
            let mut lead = before[..cue_start].trim_end();
            let mut has = having.is_match(&before[cue_start..]);
            for verb in ["have", "has", "had"] {
                if let Some(rest) = lead.strip_suffix(verb) {
                    if rest.is_empty() || rest.ends_with(' ') {
                        lead = rest;
                        has = true;
                    }
                }
            }
            if has && foreign_subject(lead) {
                cue = Cue::Muddled;
            }
        }
        // "Nobody has the spirit box", "we don't have the spirit box": as
        // likely about the tool as about its result.
        if tool_named && cue == Cue::Negated {
            let stretch = last_negation.map_or(Vec::new(), |found| words(&before[found.start()..]));
            let article = stretch
                .last()
                .is_some_and(|word| ["the", "my", "our", "a", "an", "this", "that"].contains(word));
            let holding = stretch.iter().any(|word| {
                ["have", "has", "had", "got", "get", "find", "found", "see", "saw", "seen"].contains(word)
            });
            if article && holding {
                cue = Cue::Muddled;
            }
        }
        // "Everything but orbs": the one thing not found, tested or not.
        let lead_in = words(&text[clause.sentence.0..clause.start]);
        if let [.., all, "but"] = lead_in.as_slice() {
            if ["everything", "all", "anything"].contains(all) {
                cue = Cue::Muddled;
            }
        }
        // "We haven't confirmed spirit box" says it is not tested yet, not
        // that it came up empty.
        if cue == Cue::Negated
            && last_negation
                .is_some_and(|found| words(&before[found.start()..]).contains(&"confirmed"))
        {
            cue = Cue::Muddled;
        }
        let negative_after = came_up_empty().is_match(after)
            || negative_result().find(after).is_some_and(|found| {
                // "Nothing more", "nothing in the kitchen": a bare
                // "nothing" is about the evidence only when little follows.
                let bare = ["nothing", "none", "nope"]
                    .iter()
                    .any(|word| found.as_str().ends_with(word));
                !bare
                    || words(&after[found.end()..]).first().is_none_or(|word| {
                        ["at", "so", "there", "yet", "still", "came", "happened", "back", "though", "again", "either", "sadly"]
                            .contains(word)
                    })
            });
        let positive_after = positive_result().is_match(after);
        // "What might it be with freezing" guesses at the ghost, not at
        // the evidence.
        let guess_end = naming().find_iter(before).last().map_or(0, |found| found.end());
        let is_pending = pending().is_match(&before[guess_end..]);
        // A bare list: "emf 5 and orbs", "and ghost orbs too". Where it was
        // seen may follow ("orbs in the kitchen"), though not for a trait
        // named for its tool: "spirit box in the van" is about the tool.
        let terse = || {
            let rest = after_start + after.len();
            only_fillers(&text, clause.start, mention.start, &ranges, &[])
                // "Spirit box and no orbs": the "no" is about the orbs.
                && (only_fillers(&text, after_start, rest, &ranges, next.map_or(&[], |_| &["no", "not"]))
                    || (!tool_named && next.is_none() && location().is_match(after)))
        };

        // "No orbs yet", "we're only missing orbs": still to find.
        static NOT_RULED_OUT: OnceLock<Regex> = OnceLock::new();
        // "We haven't ruled out spirit box": still open.
        let not_ruled_out = pattern(
            &NOT_RULED_OUT,
            r"(?:n't|\bnot|\bnever|\bcannot|\bdont|\bcant) (?:\w+ ){0,2}(?:rule|ruled|rules|ruling) out\b",
        );
        let still_open = outstanding().is_match(&text[mention.end..clause.end])
            || (next.is_none() && hedged().is_match(after))
            || tool_listed
            || not_ruled_out.is_match(&text[clause.start..clause.end]);
        // "It's freezing or orbs" picks neither. "No orbs or freezing"
        // denies both.
        let either = cue != Cue::Negated
            && !negative_after
            && words(&text[clause.start..clause.end]).contains(&"or");
        let polarity = if still_open || either {
            Polarity::Unclear
        } else if let Some(said) = level_says {
            said
        } else if negative_after && cue != Cue::Negated {
            Polarity::Absent
        } else if is_pending || cue == Cue::Muddled || negative_after {
            Polarity::Unclear
        } else if cue == Cue::Negated {
            Polarity::Absent
        } else if bare {
            // The tool by its short name alone: "we have emf".
            if cue != Cue::Affirmed {
                continue;
            }
            Polarity::Unclear
        } else if cue == Cue::Held && !positive_after {
            Polarity::Unclear
        } else if cue != Cue::None || positive_after || terse() {
            Polarity::Seen
        } else {
            Polarity::Unclear
        };
        // Only a sentence understood whole reports anything.
        let mut reported = settled(polarity, &text, clause_at, &clauses, &ranges);
        // "No orbs in the basement" is about one room, not the ghost.
        if reported == Polarity::Absent && in_one_room(&text, clause, &ranges) {
            reported = Polarity::Unclear;
        }

        if !clause.question {
            judged.push((mention.known, reported, false));
            continue;
        }
        if polarity == Polarity::Unclear {
            continue;
        }
        // Inside a question, only the player plainly saying what they have
        // is a report: "we have emf 5 and freezing, what could it be?".
        // Not "do we have orbs", nor "if I have the spirit box, ...".
        let lead = &text[clause.part_start..mention.start];
        // A request to narrow it down run on after it does not make the
        // report a question: "we have emf 5 and freezing what could it be?".
        let run_on = !opens_question(&text[clause.part_start..clause.end])
            && closing_question().is_match(&text[clause.part_start..clause.sentence.1]);
        let stated = (!clause.asked || run_on)
            && own_report().find_iter(lead).any(|found| {
                let leading = &lead[..found.start()];
                !words(leading).last().is_some_and(|word| {
                    [
                        "do", "did", "does", "have", "can", "could", "should", "would", "will",
                        "is", "are", "if", "when", "once", "unless", "whether", "say", "suppose",
                    ]
                    .contains(&word)
                }) && !pending().is_match(leading)
            });
        if stated {
            if reported != Polarity::Unclear {
                judged.push((mention.known, reported, false));
            }
            continue;
        }
        // Otherwise it is looked up, when the question asks which entity
        // fits: "which ghost has freezing and orbs?", "could it be a Mare
        // with no orbs?".
        let sentence = &text[clause.sentence.0..clause.sentence.1];
        let lookup = naming().is_match(sentence)
            || ["which ", "what ", "what kind of ", "what type of "]
                .iter()
                .any(|word| sentence.contains(&format!("{word}{noun}")));
        if lookup {
            judged.push((mention.known, polarity, true));
        }
    }

    let mut reading = Reading::default();
    for (index, known) in traits.iter().enumerate() {
        let Some((_, polarity, asked)) = judged.iter().rev().find(|(known, _, _)| *known == index)
        else {
            continue;
        };
        let noted = if *asked { &mut reading.asked } else { &mut reading.said };
        let list = match polarity {
            Polarity::Seen => &mut noted.confirmed,
            Polarity::Absent => &mut noted.ruled_out,
            Polarity::Unclear => &mut reading.unclear,
        };
        list.push(known.name.clone());
    }
    reading
}

/// A line asking the player to say plainly whether they found a trait the
/// message only named.
pub fn clarifying_question(unclear: &[String]) -> String {
    let names: Vec<String> = unclear.iter().map(|name| format!("**{name}**")).collect();
    let first = unclear.first().map(String::as_str).unwrap_or_default();
    if unclear.len() > 1 {
        // A "yes" could not say which one.
        return format!(
            "I heard {} but not which of them you found. Which is it? Say \"we have {first}\", or \"no {first}\" to rule it out. \"Undo\" takes back the last thing I noted.",
            listed(&names)
        );
    }
    format!(
        "I heard {} but not whether you found it. Did you? Say \"yes\", or \"no {first}\" to rule it out. \"Undo\" takes back the last thing I noted.",
        listed(&names)
    )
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

/// Whether the player says they are starting over, so earlier evidence no
/// longer counts.
///
/// Clearing what was noted takes the whole message being that statement:
/// lead-in words, a reset phrase ("new contract", "we're starting over",
/// "reset", "next ghost", "zero evidence"), then at most one closing, which
/// is small talk or a question that opens "what should/do/can we/I" and
/// runs to the end ("New contract. What should I look for first?"). After
/// a "next ..." phrase only small talk may close. Any
/// other word in the message and nothing is cleared: not a question that
/// holds the same words ("how do I reset the breaker"), a denial ("don't
/// start over"), a passing mention ("we'll get it next game") or a phrase
/// that runs on ("new contract, maybe later").
pub fn starts_over(question: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let lead = r"(?:(?:ok|okay|alright|right|so|hey|well|and|yeah|yes|spectre|coach)(?: \|)? )*";
    let reset = "(?:(?:let's|lets|just|please) )*reset(?: (?:it|that|this|everything|all|the evidence|evidence|the list|progress))*";
    let over = "(?:(?:we're|we are|i'm|let's|lets) )?(?:start|starting) over";
    let onto = "(?:(?:we're|we are|i'm|this is)(?: now)? )?(?:(?:on|on to|onto|moving on to|moving to|starting|playing|doing|time for) )?(?:(?:a|the) )?";
    let fresh = "(?:new (?:game|round|contract|investigation|match)|different ghost|fresh start|zero evidence)";
    let next = "next (?:contract|round|game|ghost)";
    let tail = "(?: (?:now|please|then|again|mode|run|this time|guys|everyone))*";
    let talk = format!(r"(?:(?: \|)? (?:{CLOSING_TALK}))?");
    let closing = format!(
        r"(?:(?: \|)? (?:{CLOSING_TALK}|what (?:should|do|can) (?:we|i) [^|?]+(?: \?)?))?"
    );
    // After "next ..." a question is about that round, not a statement
    // that it has begun: "Next round, what should we bring?".
    let whole = pattern(
        &PATTERN,
        &format!(
            "^{lead}(?:(?:{reset}|{over}|{onto}{fresh}){tail}{closing}|{onto}{next}{tail}{talk})$"
        ),
    );
    whole.is_match(&canonical(&normalised(question), &[], &[]))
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

/// Entities the wiki listed at its last sync that the table has no row
/// for: their page failed to import, or its traits could not be read.
/// Pages the profile says are not entities are left out. Empty when no
/// listing was ever recorded: nothing is then known to be missing.
pub fn missing_entities(store: &Store, identification: &Identification) -> Result<Vec<String>> {
    let mut missing = store.entity_completeness(ENTITY_TRAITS)?.missing();
    missing.retain(|entity| !identification.non_entity_titles.contains(entity));
    Ok(missing)
}

/// The line that marks a shortlist as incomplete and names what the table
/// lacks. Empty when nothing is missing.
fn incomplete_note(identification: &Identification, missing: &[String]) -> String {
    const NAMED: usize = 8;
    if missing.is_empty() {
        return String::new();
    }
    let mut names: Vec<String> = missing.iter().take(NAMED).cloned().collect();
    if missing.len() > NAMED {
        names.push(format!("{} more", missing.len() - NAMED));
    }
    let could = if missing.len() == 1 { "it" } else { "any of them" };
    format!(
        "**This list is incomplete.** The wiki import has no {} for {}, so {could} could fit too. Run setup again from the settings window to finish the import.",
        identification.trait_noun,
        listed(&names)
    )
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

/// The shortlist for the player, as Markdown. `missing` names the entities
/// the table has no row for: with any, the shortlist says so and never
/// words a match as the only one possible.
fn lead(
    identification: &Identification,
    observation: &Observation,
    matches: &[Candidate],
    missing: &[String],
) -> String {
    let entity = &identification.entity_noun;
    let seen = seen(observation);
    let next_shown = next_check(identification, observation, matches)
        .map(|next| next.markdown())
        .unwrap_or_default();
    let note = incomplete_note(identification, missing);
    let count = |many: usize| {
        if missing.is_empty() {
            many.to_string()
        } else {
            format!("At least {many}")
        }
    };
    let text = match matches {
        [] if !missing.is_empty() => {
            format!("No {entity} in my table fits **{seen}** [1].")
        }
        [only] if !missing.is_empty() => {
            let mut text = format!(
                "With **{seen}** the only {entity} in my table that fits is **{}** [1].",
                only.entity
            );
            if !only.remaining.is_empty() {
                text.push_str(&format!(" It would also show {}.", only.remaining.join(" + ")));
            }
            text
        }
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
                count(many.len())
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
                count(many.len())
            );
            for candidate in many {
                let remaining =
                    if candidate.remaining.is_empty() { "nothing".to_string() } else { candidate.remaining.join(" + ") };
                text.push_str(&format!("| **{}** | {remaining} |\n", candidate.entity));
            }
            text.push_str(&next_shown);
            text.trim_end().to_string()
        }
    };
    if note.is_empty() {
        text
    } else {
        format!("{text}\n\n{note}")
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
    let missing = missing_entities(store, identification)?;
    let fits = match names.len() {
        0 if !missing.is_empty() => format!("No {entity} in my table fits that."),
        0 => format!("No {entity} fits that, so one of them is probably off."),
        1 if !missing.is_empty() => {
            format!("**{}** is the only {entity} in my table that fits.", names[0])
        }
        1 => format!("Only **{}** fits.", names[0]),
        count if !missing.is_empty() && count > 8 => {
            format!("At least {count} {entity}s still fit.")
        }
        count if !missing.is_empty() => {
            format!("At least {count} {entity}s still fit: {}.", listed(&names))
        }
        count if count > 8 => format!("{count} {entity}s still fit."),
        count => format!("{count} {entity}s still fit: {}.", listed(&names)),
    };
    text.push_str(&format!("\n{fits}"));
    let next = next_check(identification, noted, &matches);
    if let Some(next) = &next {
        text.push_str(&format!("\n{}", next.markdown()));
    }
    if !missing.is_empty() {
        text.push_str(&format!("\n\n{}", incomplete_note(identification, &missing)));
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
    let missing = missing_entities(store, identification)?;
    if !fits.is_empty() {
        let names: Vec<&str> = fits
            .iter()
            .map(|candidate| candidate.entity.as_str())
            .collect();
        if missing.is_empty() {
            text.push_str(&format!(
                "The only {entity}s that fit that {evidence}: {}.",
                names.join(", ")
            ));
        } else {
            text.push_str(&format!(
                "The {entity}s in the table that fit that {evidence}: {}.",
                names.join(", ")
            ));
        }
    }
    if !missing.is_empty() {
        // The model must not pass the list on as complete either.
        text.push_str(&format!(
            " The table is incomplete: it has no {evidence} for {}, so any of those could fit too.",
            missing.join(", ")
        ));
    }
    Ok(Some(text.trim_end().to_string()))
}

/// Builds the lookup brief for a question, when the question is asking to
/// narrow down an entity from traits and a table is available.
///
/// `reading` is what this message says (see [`read`]) and `noted` the
/// evidence from earlier in the conversation. What it reports is merged
/// into `noted`, so "we got freezing" followed later by "and orbs too"
/// narrows on both. What it only asks about ("which ghost has orbs?")
/// narrows this one reply and is not kept.
pub fn brief(
    store: &Store,
    identification: &Identification,
    question: &str,
    reading: &Reading,
    noted: &mut Observation,
) -> Result<Option<Brief>> {
    noted.merge(&reading.said);
    let mut observation = noted.clone();
    observation.merge(&reading.asked);
    let put_forward = reading.put_forward();
    if !wants_identification(question, &put_forward, &observation, &identification.entity_noun) {
        return Ok(None);
    }
    let Some(source) = table_source(store, identification)? else {
        return Ok(None);
    };
    let matches = candidates(&table(store, identification)?, &observation);
    let missing = missing_entities(store, identification)?;
    let lead = lead(identification, &observation, &matches, &missing);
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
    use crate::kb::testing::{page, TempKb};
    use crate::kb::Fact;

    fn identification() -> Identification {
        GameProfile::parse(include_str!("../../../games/phasmophobia.toml"))
            .unwrap()
            .identification
            .unwrap()
    }

    fn observe(question: &str) -> Observation {
        read(question, &identification()).said
    }

    fn observed(question: &str) -> (Vec<String>, Vec<String>) {
        let observation = observe(question);
        (observation.confirmed, observation.ruled_out)
    }

    fn unclear(question: &str) -> Vec<String> {
        read(question, &identification()).unclear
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
            lead(&identification, &observation, &matches, &[]),
            "With **EMF Level 5, no Ghost Orb** it can only be **Beta** [1]. Grab Freezing Temperatures + Ultraviolet if you want to lock it in."
        );
        let nothing = Observation {
            confirmed: names(&["Ghost Writing"]),
            ruled_out: vec![],
        };
        assert_eq!(
            lead(&identification, &nothing, &candidates(&sample_table(), &nothing), &[]),
            "No ghost fits **Ghost Writing**, so one of those is probably off. Worth re-checking them [1]."
        );
    }

    const WIKI: &str = "https://wiki/api.php";

    /// A knowledge base holding the ghosts in `stored`, each with its
    /// evidence, after a sync at which the wiki listed `listed`.
    fn kb_with(stored: &[(&str, &[&str])], listed: &[&str]) -> TempKb {
        let kb = TempKb::new("model-a");
        for (ghost, evidence) in stored {
            let mut document = page(&format!("https://wiki/{ghost}"), ghost, "A ghost.");
            document.origin = Some(WIKI.into());
            document.facts = vec![Fact {
                kind: ENTITY_TRAITS.into(),
                subject: ghost.to_string(),
                value: serde_json::to_string(evidence).unwrap(),
            }];
            kb.seed(&document);
        }
        if !listed.is_empty() {
            kb.store
                .set_listed_entities(WIKI, ENTITY_TRAITS, &names(listed), "2026-01-01T00:00:00Z")
                .unwrap();
        }
        kb
    }

    const MOROI: (&str, &[&str]) = ("Moroi", &["Spirit Box", "Ghost Writing", "Freezing Temperatures"]);
    const ONRYO: (&str, &[&str]) = ("Onryo", &["Spirit Box", "Ghost Orb", "Freezing Temperatures"]);
    const WRAITH: (&str, &[&str]) = ("Wraith", &["EMF Level 5", "Spirit Box", "D.O.T.S. Projector"]);

    fn shortlist(kb: &TempKb, message: &str) -> String {
        let identification = identification();
        let reading = read(message, &identification);
        brief(&kb.store, &identification, message, &reading, &mut Observation::default())
            .unwrap()
            .expect("a shortlist")
            .lead
    }

    #[test]
    fn shortlist_is_marked_incomplete_when_a_listed_ghost_has_no_facts() {
        let report = "we have spirit box and freezing temps";
        // Everything listed is stored: two fit, and the list says so plainly.
        let whole = kb_with(&[MOROI, ONRYO, WRAITH], &["Moroi", "Onryo", "Wraith"]);
        let lead = shortlist(&whole, report);
        assert!(lead.starts_with("2 ghosts still fit"), "{lead}");
        assert!(!lead.contains("incomplete"), "{lead}");

        // Onryo's page failed, or its infobox could not be read.
        let partial = kb_with(&[MOROI, WRAITH], &["Ghost", "Moroi", "Onryo", "Wraith"]);
        let identification = identification();
        assert_eq!(missing_entities(&partial.store, &identification).unwrap(), ["Onryo"]);
        let lead = shortlist(&partial, report);
        assert!(!lead.contains("can only be"), "{lead}");
        assert!(lead.contains("**Moroi**"), "{lead}");
        assert!(
            lead.ends_with(
                "**This list is incomplete.** The wiki import has no evidence for Onryo, so it could fit too. Run setup again from the settings window to finish the import."
            ),
            "{lead}"
        );
        // Several left, none left: labelled all the same.
        let lead = shortlist(&partial, "we have spirit box");
        assert!(lead.starts_with("At least 2 ghosts still fit"), "{lead}");
        assert!(lead.contains("no evidence for Onryo"), "{lead}");
        let lead = shortlist(&partial, "we have orbs and freezing");
        assert!(lead.starts_with("No ghost in my table fits"), "{lead}");
        assert!(lead.contains("no evidence for Onryo"), "{lead}");

        // The recap and what the model is told say it too.
        let noted = Observation {
            confirmed: names(&["Spirit Box", "Freezing Temperatures"]),
            ruled_out: vec![],
        };
        let recap = checklist(&partial.store, &identification, &noted).unwrap().unwrap().lead;
        assert!(!recap.contains("Only **Moroi** fits"), "{recap}");
        assert!(recap.contains("This list is incomplete") && recap.contains("Onryo"), "{recap}");
        let told = summary(&partial.store, &identification, &noted).unwrap().unwrap();
        assert!(!told.contains("The only ghosts"), "{told}");
        assert!(told.contains("The table is incomplete") && told.contains("Onryo"), "{told}");
        let recap = checklist(&whole.store, &identification, &noted).unwrap().unwrap().lead;
        assert!(recap.contains("2 ghosts still fit: Moroi and Onryo."), "{recap}");
    }

    #[test]
    fn a_table_with_no_recorded_listing_is_not_called_incomplete() {
        // A knowledge base from before listings were recorded.
        let old = kb_with(&[MOROI, WRAITH], &[]);
        assert!(missing_entities(&old.store, &identification()).unwrap().is_empty());
        let lead = shortlist(&old, "we have spirit box and freezing temps");
        assert!(lead.contains("it can only be **Moroi**"), "{lead}");
        // Pages in the ghost category that are not ghosts do not count.
        let whole = kb_with(&[MOROI, WRAITH], &["Ghost", "Ghost Model", "Moroi", "Wraith"]);
        assert!(missing_entities(&whole.store, &identification()).unwrap().is_empty());
    }

    #[test]
    fn only_steps_in_for_identification_questions() {
        let wants = |question: &str| {
            let said = read(question, &identification()).put_forward();
            wants_identification(question, &said, &said, "ghost")
        };
        assert!(wants("emf 5 and orbs"));
        assert!(wants("which ghost has no spirit box"));
        assert!(wants("Which ghost has freezing and orbs?"));
        assert!(!wants("how does the spirit box work"));
        assert!(!wants("how fast is the revenant"));
    }

    #[test]
    fn evidence_adds_up_across_the_conversation() {
        let mut noted = Observation::default();
        let first = observe("we got freezing temps");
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
        // Nor does it clear anything: only a message that is a reset
        // phrase and nothing else does.
        assert!(!starts_over(zero));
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

        let second = observe("and ghost orbs too");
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
        noted.merge(&observe("actually no ghost orbs"));
        assert_eq!(
            (noted.confirmed.clone(), noted.ruled_out.clone()),
            (names(&["Freezing Temperatures"]), names(&["Ghost Orb"]))
        );
        assert!(starts_over("ok new contract") && !starts_over("is this a new ghost type"));
    }

    #[test]
    fn a_question_about_equipment_reports_nothing() {
        for question in [
            "how does the spirit box work",
            "does the spirit box need the lights off",
            "where do I put the EMF reader",
            "is it dangerous to read the book",
            "why is my uv light flickering",
            "are fingerprints visible without a light",
            "how do I use the dots projector?",
            "do we have ghost orbs",
            "The spirit box works in the dark?",
            "what do I do with the ghost book",
            "does the ghost with freezing temps hunt faster",
        ] {
            assert_eq!(
                read(question, &identification()),
                Reading::default(),
                "{question}"
            );
        }
        // A lookup is answered from what it names, and stores none of it.
        let lookup = read("could it be a mare with freezing and no orbs", &identification());
        assert_eq!(lookup.said, Observation::default());
        assert_eq!(
            (lookup.asked.confirmed, lookup.asked.ruled_out),
            (names(&["Freezing Temperatures"]), names(&["Ghost Orb"]))
        );
    }

    /// What a message should do to what is noted.
    enum Stored {
        Confirmed(&'static str),
        RuledOut(&'static str),
        Nothing,
    }

    #[test]
    fn ordinary_speech_is_stored_only_when_it_reports() {
        use Stored::*;
        let table = [
            // A negator earlier in the clause governs a later have/see.
            ("I can't see any orbs", RuledOut("Ghost Orb")),
            ("we're not getting freezing", RuledOut("Freezing Temperatures")),
            // The lead's ruling: not tested yet, so the player is asked.
            ("we haven't confirmed spirit box", Nothing),
            ("we don't really have orbs", RuledOut("Ghost Orb")),
            ("we couldn't find any fingerprints", RuledOut("Ultraviolet")),
            ("I cannot see orbs anywhere", RuledOut("Ghost Orb")),
            ("we never got ghost writing", RuledOut("Ghost Writing")),
            ("it's not like we have orbs", Nothing),
            // A negative about something else does not flip a report.
            ("we got emf 5 and nothing else", Nothing),
            // What the ghost is said to do may be the result: asked about.
            ("we have freezing and the ghost isn't hunting", Nothing),
            ("we got spirit box no problem", Nothing),
            ("we have orbs and no idea what else", Nothing),
            ("we found fingerprints but nothing in the kitchen", Nothing),
            ("we have freezing, the ghost never showed", Nothing),
            ("we got ghost writing and it isn't hunting yet", Nothing),
            // Holding or using a tool is not a result.
            ("I'm going in with the spirit box", Nothing),
            ("I have the book", Nothing),
            ("I've got the uv light", Nothing),
            // "The uv" is the torch.
            ("I've got the UV", Nothing),
            ("I don't have the UV", Nothing),
            ("I can't find the UV", Nothing),
            ("where is the uv?", Nothing),
            ("I have the spirit box", Nothing),
            ("we've got the dots projector set up", Nothing),
            ("I'm holding the spirit box", Nothing),
            ("spirit box in the van", Nothing),
            ("grab the emf reader", Nothing),
            ("I put the ghost book in the kitchen", Nothing),
            ("we brought the spirit box and the uv light", Nothing),
            ("I see the spirit box", Nothing),
            ("we found the spirit box", Nothing),
            ("I got spirit box in my hand", Nothing),
            ("there is a spirit box in the truck", Nothing),
            // More denials and reports of the same kinds.
            ("nobody has seen orbs", RuledOut("Ghost Orb")),
            ("none of us have seen orbs", RuledOut("Ghost Orb")),
            ("there aren't any orbs", RuledOut("Ghost Orb")),
            ("still no freezing", RuledOut("Freezing Temperatures")),
            ("zero orbs", RuledOut("Ghost Orb")),
            ("I don't think we have freezing", Nothing),
            ("there's no way we have orbs", Nothing),
            ("we found fingerprints nothing more", Nothing),
            ("orbs confirmed and it never hunts", Nothing),
            ("we got spirit box not long ago", Nothing),
            ("assuming we have orbs it's a mimic", Nothing),
            ("I wonder if we have orbs", Nothing),
            // A question never writes evidence, whichever part asks.
            ("suppose we have orbs, what then", Nothing),
            ("say we have freezing and orbs, which ghost", Nothing),
            ("tell me which ghost has orbs", Nothing),
            ("freezing confirmed?", Nothing),
            ("With the spirit box, do we need the lights off?", Nothing),
            ("If I have the spirit box, does it hunt faster?", Nothing),
            ("If we have freezing, is it a demon?", Nothing),
            ("When we get orbs, what does that mean?", Nothing),
            ("Which ghost has freezing and orbs?", Nothing),
            ("What ghosts don't have spirit box?", Nothing),
            ("which ghost has no spirit box", Nothing),
            ("what ghost could it be with emf 5", Nothing),
            ("Is it a demon if we have freezing?", Nothing),
            ("do we have orbs", Nothing),
            ("we have orbs?", Nothing),
            ("the book is in the kitchen", Nothing),
            ("should we have freezing by now", Nothing),
            // Things still wanted, guessed at or supposed.
            ("if we get freezing it's a demon", Nothing),
            ("we should have orbs by now", Nothing),
            ("hopefully we see orbs", Nothing),
            // Natural reports are stored.
            ("there are orbs", Confirmed("Ghost Orb")),
            ("we're seeing orbs", Confirmed("Ghost Orb")),
            ("ghost orbs in the kitchen", Confirmed("Ghost Orb")),
            ("fingerprints on the door", Confirmed("Ultraviolet")),
            ("picked up emf 5", Confirmed("EMF Level 5")),
            ("the spirit box answered", Confirmed("Spirit Box")),
            ("we got a spirit box response", Confirmed("Spirit Box")),
            ("there were fingerprints on the light switch", Confirmed("Ultraviolet")),
            ("we have freezing temps, what now?", Confirmed("Freezing Temperatures")),
            // "Missing" and "yet" mean still to find, not ruled out.
            ("we're just missing orbs", Nothing),
            ("we're only missing ghost writing", Nothing),
            ("we haven't found ghost writing yet", Nothing),
            ("no orbs yet", Nothing),
            ("still need freezing", Nothing),
            ("we're lacking spirit box", Nothing),
            ("orbs are the only thing missing", Nothing),
            ("we still need to find fingerprints", Nothing),
            ("haven't got freezing yet", Nothing),
            ("yet to see orbs", Nothing),
            ("just orbs left to find", Nothing),
            ("all we need is freezing", Nothing),
            ("freezing isn't confirmed", Nothing),
            ("spirit box hasn't responded yet", Nothing),
            ("we have not confirmed orbs", Nothing),
            ("two down, orbs to go", Nothing),
            // A tool set up or running is held, not a result.
            ("we've got dots set up in the hallway", Nothing),
            ("I have dots set up", Nothing),
            ("got spirit box running", Nothing),
            ("we have spirit box going", Nothing),
            ("spirit box is on the table", Nothing),
            ("I placed the dots projector", Nothing),
            ("dots is down in the basement", Nothing),
            ("I left the uv light upstairs", Nothing),
            ("we have a spirit box each", Nothing),
            ("I'm carrying the emf", Nothing),
            ("the writing book is open", Nothing),
            ("got dots placed by the door", Nothing),
            ("we have dots", Confirmed("D.O.T.S. Projector")),
            // Facts about a ghost type are not the player's evidence.
            ("it can't be a mimic because a mimic has orbs", Nothing),
            ("Demons have freezing", Nothing),
            ("the mimic always has orbs", Nothing),
            ("a banshee doesn't have freezing", Nothing),
            ("a wraith never has fingerprints", Nothing),
            ("the wiki says shades have freezing", Nothing),
            ("a demon would have freezing", Nothing),
            ("oni don't have orbs", Nothing),
            ("the hantu has freezing", Nothing),
            ("a mimic has no orbs", Nothing),
            ("mimics always show orbs", Nothing),
            ("ghosts with freezing hunt early", Nothing),
            ("it has freezing", Nothing),
            ("the ghost has orbs", Nothing),
            ("my teammate has orbs", Confirmed("Ghost Orb")),
            ("so far we have orbs", Confirmed("Ghost Orb")),
            ("the ghost doesn't have orbs", Nothing),
            // Another game's evidence is not this ghost's.
            ("we had orbs last game", Nothing),
            ("last game it was freezing and orbs", Nothing),
            ("last round we got spirit box", Nothing),
            ("last round, we got spirit box", Nothing),
            ("the previous ghost had fingerprints", Nothing),
            ("yesterday we found ghost writing", Nothing),
            ("last time there were orbs", Nothing),
            ("we had freezing on the last contract", Nothing),
            // Either/or picks neither.
            ("it's freezing or orbs", Nothing),
            ("either orbs or freezing", Nothing),
            ("we have orbs or fingerprints, not sure", Nothing),
            ("it's either spirit box or writing", Nothing),
            // A negator anywhere in the clause.
            ("we have not seen any orbs", RuledOut("Ghost Orb")),
            ("there haven't been any orbs", RuledOut("Ghost Orb")),
            ("I don't see freezing anywhere", RuledOut("Freezing Temperatures")),
            ("not seeing any fingerprints", RuledOut("Ultraviolet")),
            ("we do not have ghost writing", RuledOut("Ghost Writing")),
            ("nobody found fingerprints", RuledOut("Ultraviolet")),
            ("we have no orbs", RuledOut("Ghost Orb")),
            ("no one's seen orbs", RuledOut("Ghost Orb")),
            ("we don't have orbs anymore", RuledOut("Ghost Orb")),
            ("we haven't had freezing at all", RuledOut("Freezing Temperatures")),
            ("I doubt we have orbs", Nothing),
            ("we hardly have orbs", Nothing),
            ("orbs are not there", Nothing),
            ("we never did get freezing", RuledOut("Freezing Temperatures")),
            ("I wish we had orbs", Nothing),
            // Told as a story: nothing stored, though it opens with "when".
            ("When we walked in there were orbs", Nothing),
            // Replies to "did you find it?" that name the evidence.
            ("yes orbs", Confirmed("Ghost Orb")),
            ("no spirit box", RuledOut("Spirit Box")),
            ("not yet on the orbs", Nothing),
            ("no we didn't get orbs", RuledOut("Ghost Orb")),
            ("yeah we found orbs", Confirmed("Ghost Orb")),
            // The result in a part of its own, after a comma.
            ("orbs, none", RuledOut("Ghost Orb")),
            ("fingerprints, none yet", Nothing),
            ("spirit box, nothing so far", RuledOut("Spirit Box")),
            // A guess tacked on after the name.
            ("we have orbs I think", Nothing),
            ("we have orbs maybe", Nothing),
            ("we have orbs probably", Nothing),
            ("we might have orbs", Nothing),
            ("we thought we had orbs", Nothing),
            // Reasoning about ghosts, not a result.
            ("you can't have orbs with a spirit", Nothing),
            ("without orbs it's a demon", Nothing),
            ("no freezing means not a demon", Nothing),
            ("orbs would make it a mimic", Nothing),
            ("spirits never have orbs", Nothing),
            ("freezing is what demons have", Nothing),
            ("mike has spirit box", Nothing),
            // The one thing not found, tested or not.
            ("we have everything except orbs", Nothing),
            ("everything but orbs", Nothing),
            ("not a single orb", Nothing),
            // The level has to be reached, not just named.
            ("emf never hit 5", Nothing),
            ("emf might hit 5", Nothing),
            ("emf hit 5", Confirmed("EMF Level 5")),
            ("emf 5 not yet", Nothing),
            // The tool, denied or lost.
            ("nobody has the spirit box", Nothing),
            ("we don't have the spirit box", Nothing),
            ("we lost the spirit box", Nothing),
            ("someone bring the spirit box", Nothing),
            ("that game we had freezing", Nothing),
            ("orbs like last time", Nothing),
            // Plain reports and denials still go through.
            ("we got nothing on orbs", RuledOut("Ghost Orb")),
            ("it isn't freezing", RuledOut("Freezing Temperatures")),
            ("that wasn't orbs", RuledOut("Ghost Orb")),
            ("uv nothing", RuledOut("Ultraviolet")),
            ("found a handprint on the window", Confirmed("Ultraviolet")),
            ("dots confirmed", Confirmed("D.O.T.S. Projector")),
            ("spirit box yes", Confirmed("Spirit Box")),
            ("looks like we have orbs", Confirmed("Ghost Orb")),
            // The result in a clause of its own.
            ("Spirit box, no response", RuledOut("Spirit Box")),
            ("Spirit box. No response.", RuledOut("Spirit Box")),
            ("Freezing temps, ruled out", RuledOut("Freezing Temperatures")),
            ("got spirit box but no response", RuledOut("Spirit Box")),
            ("Orbs, we don't have any", Nothing),
            ("Fingerprints, haven't seen any", Nothing),
            ("we have spirit box, it's not responding", Nothing),
            ("we have spirit box but it's not responding", Nothing),
            ("we have spirit box and it isn't answering", Nothing),
            ("We have spirit box. It's not responding.", Nothing),
            ("I saw orbs but it was just dust", Nothing),
            // Negators.
            ("we ain't got orbs", RuledOut("Ghost Orb")),
            ("we ain't seen any orbs", RuledOut("Ghost Orb")),
            ("we hadn't seen orbs", RuledOut("Ghost Orb")),
            ("you won't see orbs", Nothing),
            ("I'm unable to see orbs", Nothing),
            // Conditionals and general facts.
            ("If it's a mimic, it has orbs", Nothing),
            ("it has orbs if it's a mimic", Nothing),
            ("we have orbs unless that's dust", Nothing),
            ("there are orbs with a mimic", Nothing),
            ("you see orbs with a mimic", Nothing),
            ("you can see orbs on the camera", Nothing),
            ("we'll see orbs eventually", Nothing),
            ("Unless it's a mimic, it has no orbs", Nothing),
            ("the last one had orbs", Nothing),
            ("we had freezing on the last one", Nothing),
            // A list of tools.
            ("I've got spirit box and the emf reader", Nothing),
            ("I have dots and a uv light", Nothing),
            // Hearsay and hedges.
            ("Mike thinks we have orbs", Nothing),
            ("I believe we have orbs", Nothing),
            ("apparently we have orbs", Nothing),
            // Not ruled out is still open.
            ("we haven't ruled out spirit box", Nothing),
            ("we can't rule out freezing", Nothing),
            ("don't rule out orbs", Nothing),
            ("no it's freezing", Nothing),
            // Any word that is not known keeps it from being stored.
            ("we have orbs obviously", Nothing),
            ("orbs showed themselves briefly", Nothing),
            ("the ghost wrote in the book", Nothing),
            // Plain reports are stored without a question.
            ("we got emf five", Confirmed("EMF Level 5")),
            ("we have fingerprints", Confirmed("Ultraviolet")),
            ("ghost writing confirmed", Confirmed("Ghost Writing")),
            ("it's not freezing", RuledOut("Freezing Temperatures")),
            ("we found orbs in the basement", Confirmed("Ghost Orb")),
            ("it is freezing", Confirmed("Freezing Temperatures")),
            ("it's freezing", Confirmed("Freezing Temperatures")),
            ("we just got orbs", Confirmed("Ghost Orb")),
            ("we got orbs guys", Confirmed("Ghost Orb")),
            ("my friend saw orbs", Confirmed("Ghost Orb")),
            ("got freezing in the bedroom", Confirmed("Freezing Temperatures")),
            ("we got writing", Confirmed("Ghost Writing")),
            ("spirit box responded", Confirmed("Spirit Box")),
            ("emf 5 in the kitchen", Confirmed("EMF Level 5")),
            ("I saw dots", Confirmed("D.O.T.S. Projector")),
            ("we have orbs, thanks", Confirmed("Ghost Orb")),
            ("we have orbs, it's a mimic", Nothing),
            ("we have orbs. the ghost is fast.", Nothing),
            ("we have orbs, the ghost is fast", Nothing),
            ("freezing, yes", Confirmed("Freezing Temperatures")),
            ("freezing, no", RuledOut("Freezing Temperatures")),
            ("there are no orbs", RuledOut("Ghost Orb")),
            ("spirit box no response", RuledOut("Spirit Box")),
            ("orbs ruled out", RuledOut("Ghost Orb")),
            ("no orbs in the ghost room", RuledOut("Ghost Orb")),
            // Taken back, or with a word that is not known: asked about.
            ("we got orbs. not really.", Nothing),
            ("we got orbs, kidding", Nothing),
            ("we got orbs, it's not there anymore", Nothing),
            ("we have orbs and it's fast", Nothing),
            ("we have fake orbs", Nothing),
            ("we have orbs sort of", Nothing),
            ("we almost had orbs", Nothing),
            ("we had orbs then lost them", Nothing),
            ("orbs maybe not", Nothing),
            ("orbs, definitely not", Nothing),
            ("no orbs like I said", Nothing),
            ("john saw orbs", Nothing),
            ("thermometer says freezing", Nothing),
            ("we got a response on the spirit box", Nothing),
            ("no response on spirit box", Nothing),
            // A clause about the ghost can be the result, so it denies as
            // easily as it changes the subject. Comma or full stop: the
            // speech-to-text picks.
            ("we have spirit box but the ghost isn't responding", Nothing),
            ("We have spirit box. But the ghost isn't responding.", Nothing),
            ("Spirit box, the ghost never answered", Nothing),
            ("Spirit box. The ghost never answered.", Nothing),
            ("Spirit box. The ghost isn't answering.", Nothing),
            ("Spirit box, the ghost isn't answering", Nothing),
            ("we have freezing. The ghost isn't hunting.", Nothing),
            // "Nothing" somewhere may be the result too.
            ("Fingerprints, nothing on the door", Nothing),
            ("Fingerprints. Nothing on the door.", Nothing),
            ("Freezing, nothing in the kitchen", Nothing),
            ("Freezing. Nothing in the kitchen.", Nothing),
            ("We found fingerprints. Nothing in the kitchen.", Nothing),
            // Taken back in a word or two.
            ("we have orbs, actually no", Nothing),
            ("We have orbs. Actually no.", Nothing),
            ("we have orbs, wait no", Nothing),
            ("We have orbs. Wait no.", Nothing),
            ("We got orbs. Wait, no.", Nothing),
            ("we got orbs, wait, no", Nothing),
            ("we have orbs, sorry", Nothing),
            ("We have orbs. Sorry.", Nothing),
            // Denied in the next sentence.
            ("Fingerprints. Haven't seen any.", Nothing),
            ("Ghost orbs. We don't have any.", Nothing),
            ("Ghost orbs, we don't have any", Nothing),
            ("We have orbs. Never mind.", Nothing),
            ("we have orbs, never mind", Nothing),
            ("We have orbs. Ok, never mind.", Nothing),
            ("we have orbs, ok, never mind", Nothing),
            ("Orbs. None.", RuledOut("Ghost Orb")),
            // Still to find.
            ("we still have orbs to find", Nothing),
            ("we have ghost writing to get", Nothing),
            ("we have freezing to check", Nothing),
            ("we've got spirit box to test", Nothing),
            // One room without it does not rule it out for the ghost.
            ("it's not freezing in the kitchen", Nothing),
            ("no fingerprints on this door", Nothing),
            ("no orbs in the basement", Nothing),
            ("no orbs upstairs", Nothing),
            ("orbs in the kitchen, none", Nothing),
            ("Orbs in the kitchen. None.", Nothing),
            ("there are no orbs in the ghost room", RuledOut("Ghost Orb")),
            // Another game, said as a place.
            ("we had freezing in the last house", Nothing),
            ("we had orbs in the first game", Nothing),
            ("that one had orbs", Nothing),
            // Explained away.
            ("I saw orbs but it's a reflection", Nothing),
            ("I saw orbs. It's a reflection.", Nothing),
            ("I saw orbs, it's a reflection", Nothing),
            // What was taken back came first: the correction stands.
            ("no wait, we have orbs", Nothing),
            ("We have orbs. Thanks.", Confirmed("Ghost Orb")),
            // "There" and "this one" are rooms too.
            ("it's not freezing in there", Nothing),
            ("no orbs in there", Nothing),
            ("no fingerprints there", Nothing),
            ("it's not freezing in this one", Nothing),
            ("no orbs here", Nothing),
            // "They" are a ghost type, not the team.
            ("it can't be a demon, they have freezing", Nothing),
            ("It can't be a demon. They have freezing.", Nothing),
            ("it might be a mimic, they have orbs", Nothing),
            ("It might be a mimic. They have orbs.", Nothing),
            ("it can't be a demon, they don't have orbs", Nothing),
            ("It can't be a demon. They don't have orbs.", Nothing),
            ("they have orbs", Nothing),
            ("you have orbs", Nothing),
            // The sentence before decides what this one is about.
            ("Last game was a mimic. We had orbs.", Nothing),
            ("last game was a mimic, we had orbs", Nothing),
            ("Could it be a mimic? It has orbs.", Nothing),
            ("it's a mimic so it has orbs", Nothing),
            // A list of tools, however it is punctuated.
            ("I've got spirit box, emf reader and a uv light", Nothing),
            ("I've got spirit box. Emf reader and a uv light.", Nothing),
            ("I've got uv in the van", Nothing),
            // Corrected or taken back part-way.
            ("we have orbs, I mean freezing", Nothing),
            ("We have orbs. I mean freezing.", Nothing),
            ("we got orbs, no wait freezing", Nothing),
            ("We got orbs. No wait. Freezing.", Nothing),
            ("We have orbs. Ok. Never mind.", Nothing),
            ("we have orbs, ok, never mind", Nothing),
            // A tag makes it a question.
            ("We have orbs, right?", Nothing),
            ("we have orbs right", Nothing),
            ("we have orbs, don't we?", Nothing),
            ("we have orbs don't we", Nothing),
            ("we don't have orbs, right?", Nothing),
            ("we don't have orbs do we", Nothing),
            ("we have orbs, correct?", Nothing),
            ("we have orbs, yeah?", Nothing),
            // Could be what to do next, or a question without its mark.
            ("ok now the spirit box", Nothing),
            ("then spirit box", Nothing),
            ("now orbs", Nothing),
            ("any orbs", Nothing),
            // A trait given both ways.
            ("we have orbs, no orbs", Nothing),
            ("no orbs, freezing", Nothing),
            ("We got freezing. Nice.", Confirmed("Freezing Temperatures")),
            ("we have orbs. What could it be?", Confirmed("Ghost Orb")),
            // A report with a question about something else: asked about.
            ("We have freezing, where do we put the spirit box?", Nothing),
            ("we got orbs, how do I use the thermometer?", Nothing),
            ("no orbs, where is the breaker?", Nothing),
            ("we have emf 5, why is it hunting", Nothing),
        ];
        let mut wrong = Vec::new();
        for (message, expected) in table {
            let reading = read(message, &identification());
            let got = (reading.said.confirmed.clone(), reading.said.ruled_out.clone());
            let want = match expected {
                Confirmed(name) => (names(&[name]), vec![]),
                RuledOut(name) => (vec![], names(&[name])),
                Nothing => (vec![], vec![]),
            };
            if got != want {
                wrong.push(format!("{message}: got {got:?}, want {want:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        // Several at once.
        for (message, confirmed, ruled_out) in [
            ("freezing temps and ghost orbs", &["Ghost Orb", "Freezing Temperatures"][..], &[][..]),
            ("spirit box and dots", &["D.O.T.S. Projector", "Spirit Box"], &[]),
            ("ultraviolet and freezing", &["Ultraviolet", "Freezing Temperatures"], &[]),
            ("we have emf 5 and freezing what could it be", &["EMF Level 5", "Freezing Temperatures"], &[]),
            // The question mark does not unsay the report.
            ("we have emf 5 and freezing what could it be?", &["EMF Level 5", "Freezing Temperatures"], &[]),
            // The "no" is spent on the orbs: freezing is never ruled out.
            // Whether the "no" covers the freezing is not plain: nothing.
            ("no orbs just freezing", &[], &[]),
            ("no orbs also freezing", &[], &[]),
            ("no orbs and freezing", &[], &[]),
            ("we have orbs and freezing, no spirit box", &["Ghost Orb", "Freezing Temperatures"], &["Spirit Box"]),
            ("ok so we got emf 5. Also no fingerprints. What should we check next?", &["EMF Level 5"], &["Ultraviolet"]),
        ] {
            let reading = read(message, &identification());
            assert_eq!(
                (reading.said.confirmed, reading.said.ruled_out),
                (names(confirmed), names(ruled_out)),
                "{message}"
            );
        }
        // Worth a question, where nothing can be stored.
        for message in [
            "I've got the UV", "I don't have the UV", "I can't find the UV",
            "We have freezing, where do we put the spirit box?",
            "we got orbs, how do I use the thermometer?",
            "no orbs, where is the breaker?", "we have emf 5, why is it hunting",
            "the ghost wrote in the book", "no it's freezing", "we haven't ruled out spirit box",
            "we have spirit box but the ghost isn't responding", "Spirit box. The ghost isn't answering.",
            "Fingerprints, nothing on the door", "we have orbs, actually no", "We got orbs. Wait, no.",
            "Fingerprints. Haven't seen any.", "We have orbs. Never mind.", "we still have orbs to find",
            "it's not freezing in the kitchen", "no fingerprints on this door", "no orbs in the basement",
            "we had freezing in the last house", "we had orbs in the first game",
            "I saw orbs but it's a reflection",
        ] {
            assert_eq!(read(message, &identification()).unclear.len(), 1, "{message}");
        }
        // The plain reports above are stored outright, with nothing left to ask.
        for message in [
            "freezing temps and ghost orbs", "we got emf five", "we have fingerprints",
            "ghost writing confirmed", "no spirit box", "it's not freezing",
            "we found orbs in the basement", "spirit box and dots", "ultraviolet and freezing",
            "it is freezing", "we have emf 5 and freezing what could it be",
        ] {
            let reading = read(message, &identification());
            assert!(reading.said.mentions() > 0 && reading.unclear.is_empty(), "{message}");
        }
    }

    #[test]
    fn ordinary_speech_resets_only_when_it_says_so() {
        for (message, reset) in [
            ("don't start over", false),
            ("it's not a different ghost", false),
            ("we'll get it next game", false),
            ("we have zero evidence so far", false),
            ("I don't want a new contract yet", false),
            ("never mind the next ghost", false),
            ("maybe we try a different map later", false),
            ("I love the new map", false),
            ("don't reset", false),
            ("should we start over", false),
            ("no new contract yet", false),
            ("we can start over later", false),
            ("that was a different ghost", false),
            ("next round we bring salt", false),
            ("let's not start over", false),
            ("the next ghost event should be soon", false),
            ("ok new contract", true),
            ("we're on a new contract", true),
            ("let's start over", true),
            ("this is a different ghost", true),
            ("reset", true),
            ("zero evidence so far", false),
            ("bring salt, next game", false),
            ("we'll do better, next round", false),
            ("we won't start over", false),
            ("I'm not starting over", false),
            ("we're not on a new contract", false),
            ("new contract after this one", false),
            ("we will start a new game soon", false),
            ("starting over is annoying", false),
            ("don't reset the evidence", false),
            ("no new game", false),
            ("almost time for a new contract", false),
            ("if we die it's a new game", false),
            ("we're starting over next time", false),
            ("reset later", false),
            ("it's still not a different ghost", false),
            ("never start over", false),
            ("next game we reset", false),
            ("I wish we could start over", false),
            ("can't wait for the next game", false),
            ("new contract?", false),
            ("new game", true),
            ("ok, new contract", true),
            ("ok, next game", true),
            ("time for a new game", true),
            ("reset the evidence", true),
            ("starting over", true),
            ("next ghost", true),
            ("after this, new contract", false),
            ("one more then a new game", false),
            ("we need a new game plan", false),
            ("the next ghost will be easier", false),
            ("it's a different ghost every time", false),
            ("we got zero evidence", false),
            ("there's zero evidence of orbs", false),
            ("we should start over", false),
            ("start over if we die", false),
            ("wait for the next round", false),
            ("new contract, maybe later", false),
            // The sentence holds more than the phrase: not wiped.
            ("we finished, new contract", false),
            ("Next round, we bring salt", false),
            ("In the next game, let's bring salt", false),
            ("For the next contract, we need more sanity pills", false),
            ("That's a different ghost", false),
            ("start over", true),
            ("new contract, let's go", true),
            ("ok we're on a new contract now", true),
            ("moving on to the next ghost", true),
            ("new round, same map", false),
            ("new contract and we have orbs", false),
            ("starting over, it's a new ghost", false),
            ("the new game is hard", false),
            ("new contract please", true),
            // The game mode named with something else: not wiped.
            ("Zero evidence in the kitchen", false),
            ("zero evidence at all", false),
            ("Zero evidence. In the kitchen.", false),
            ("zero evidence, in the kitchen", false),
            ("zero evidence and we're in the ghost room", false),
            ("fresh start", true),
            ("New contract. What should I look for first?", true),
            ("new contract what should we do", true),
            ("New contract. Maybe later.", false),
            ("New contract. The ghost is fast.", false),
            ("so it's a different ghost", false),
            ("ok now reset it", false),
            ("ok reset it", true),
            ("new contract, right?", false),
            ("start over, should we", false),
            ("zero evidence on this door", false),
            ("zero evidence this time", true),
            ("we're playing zero evidence now", true),
            // Says which map this contract is on, not that a new one began.
            ("we're on the new map", false),
            ("it's a new map", false),
            ("starting over now", true),
            // After "next ..." a question is about that round.
            ("Next round, what should we bring?", false),
            ("next game what do we need", false),
            ("moving on to the next ghost, what should we check first?", false),
            ("next ghost, thanks", true),
            ("New round. What should we bring?", true),
        ] {
            assert_eq!(starts_over(message), reset, "{message}");
        }
    }

    #[test]
    fn a_negative_after_the_evidence_name_is_not_confirmed() {
        for report in [
            "the spirit box isn't responding",
            "The spirit box isn\u{2019}t responding.",
            "spirit box is negative",
            "we tried the spirit box and got nothing",
            "nothing on the spirit box",
        ] {
            assert_eq!(observed(report), (vec![], names(&["Spirit Box"])), "{report}");
        }
        assert_eq!(
            observed("freezing is ruled out"),
            (vec![], names(&["Freezing Temperatures"]))
        );
        // A message that changes its mind, or goes on to reason about the
        // ghost, is more than a report: asked about, not stored.
        for remark in [
            "I thought there were no orbs but we just saw orbs",
            "orbs, no wait, not orbs, it was dust",
            "we have spirit box so it's not a demon",
        ] {
            let reading = read(remark, &identification());
            assert_eq!(reading.said, Observation::default(), "{remark}");
            assert_eq!(reading.unclear.len(), 1, "{remark}");
        }
        assert_eq!(
            observed("spirit box and no orbs"),
            (names(&["Spirit Box"]), names(&["Ghost Orb"]))
        );
        // "Or" after a negation denies both.
        assert_eq!(
            observed("no orbs or freezing"),
            (vec![], names(&["Ghost Orb", "Freezing Temperatures"]))
        );
        assert_eq!(
            observed("neither orbs nor freezing"),
            (vec![], names(&["Ghost Orb", "Freezing Temperatures"]))
        );
    }

    #[test]
    fn a_message_that_is_more_than_a_report_writes_nothing() {
        for message in [
            "We have orbs. Actually that was the last house.",
            "we have orbs, or we did before the hunt",
            "We have freezing. Or not. I can't tell.",
            "we have orbs and freezing, well, not freezing",
            "No orbs. I lied, there are orbs. Kidding.",
            "we have orbs if you count the camera glitch",
            "Mike says we have orbs. We have orbs.",
            "We have orbs. Mike says no.",
            "we have orbs, says the guy who can't see",
            "Not sure. We have orbs.",
            "Maybe. Freezing.",
            "If it's a demon. We have freezing.",
            "Demons. They have freezing.",
            "A mimic. It has orbs.",
            "Is it a mimic? We have orbs.",
            "Do we? We have orbs.",
            "we have orbs, the wiki says mimics do too",
            "Freezing, that's what the wiki says for a demon",
            "we have freezing, it said on the last map",
            "Yesterday. We had orbs and freezing.",
            "Last time. Orbs and freezing.",
            "Orbs. Freezing. Kidding.",
            "orbs and freezing, I wish",
            "we have orbs and freezing, not",
            "we have orbs not",
            "we have orbs, psych",
            "We have orbs. No we don't.",
            "we don't have orbs, yes we do",
            "No spirit box. Wait. It answered.",
            "spirit box no response, oh wait it just talked",
            "no freezing in the hallway, no orbs in the kitchen",
            "No orbs. In the kitchen.",
            "no orbs, at least in here",
            "No fingerprints. On that door anyway.",
            "we have orbs, in the last game anyway",
            "We have orbs. Last game.",
            "I've got spirit box. And the thermometer.",
            "We have dots. Set up in the hall.",
            "we have spirit box, set up and ready",
            "we have emf. Level 3.",
            "emf 5, almost",
            "We got emf. Five times.",
            "we have orbs, don't we",
            "We have orbs. Right?",
            "Orbs. Yeah?",
            "we have orbs, you think?",
            "we have orbs, what do you mean no",
            "we have freezing, why is it not freezing",
            "now freezing, then orbs",
            "next orbs",
            "freezing first, then orbs",
            "orbs and freezing are what we need",
            "Orbs and freezing. That's what a mimic has.",
            "we need orbs. We have freezing to find.",
            "we have orbs, still need freezing",
            "they said we have orbs",
            "you said we have orbs",
            "I said no orbs. You said orbs.",
            "the ghost has orbs, the other one had freezing",
            "new contract, we have orbs",
        ] {
            let reading = read(message, &identification());
            assert_eq!(reading.said, Observation::default(), "{message}");
            assert!(!starts_over(message), "{message}");
        }
    }

    #[test]
    fn a_reading_below_the_level_reports_nothing() {
        for report in ["EMF only goes up to 3", "emf 2", "we got emf level 3", "emf reader hit four"] {
            assert_eq!(read(report, &identification()), Reading::default(), "{report}");
        }
        assert_eq!(observed("we got emf 5"), (names(&["EMF Level 5"]), vec![]));
        assert_eq!(observed("we have emf at five"), (names(&["EMF Level 5"]), vec![]));
        // The tool by name is not the reading.
        assert_eq!(read("I dropped the emf reader", &identification()), Reading::default());
        assert_eq!(unclear("we have emf"), names(&["EMF Level 5"]));
    }

    #[test]
    fn naming_evidence_without_a_result_is_unclear_and_not_stored() {
        for remark in [
            "the spirit box is acting weird",
            "we found the bone and the spirit box is acting up",
            "I think we have spirit box",
            "we still need to see spirit box",
        ] {
            let reading = read(remark, &identification());
            assert_eq!(reading.said, Observation::default(), "{remark}");
            assert_eq!(reading.unclear.len(), 1, "{remark}");
        }
    }

    #[test]
    fn only_a_statement_starts_over() {
        for statement in [
            "ok new contract",
            "reset",
            "Okay, reset everything.",
            "we're starting over",
            "on to the next ghost",
            "New contract. What should I look for first?",
            "we're playing zero evidence",
        ] {
            assert!(starts_over(statement), "{statement}");
        }
        for other in [
            "how do I reset the breaker",
            "does the next ghost event drain sanity",
            "does a different map change sanity drain",
            "how do I play zero evidence",
            "what happens if I reset the fuse box while the ghost is hunting us",
            "is there a different map with a smaller kitchen",
            "we have no evidence of a hunt yet",
            "the next ghost event should be soon",
            "I had to reset the breaker twice",
            "is this a new ghost type",
        ] {
            assert!(!starts_over(other), "{other}");
        }
    }
}
