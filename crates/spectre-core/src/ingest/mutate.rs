//! Wrong notes made on purpose from correct ones, to measure a check.
//!
//! Reading notes by hand finds about two wrong ones in twenty-six, far too
//! few to say how often a check catches a wrong note. Code can make hundreds:
//! take a note known to be right and change one thing so that it is wrong.
//! Each change here is small and only made where it is safe, because a
//! "wrong" note that is in fact still right makes a check look worse than it
//! is, and one that is wrong only in its grammar makes it look better. Where
//! nothing safe applies, no mutation is made.
//!
//! The result is very likely wrong, not certainly wrong, and code cannot
//! tell the difference. A swapped name is the weakest kind: "A Jinn can hunt
//! at 50% sanity" is just as true of most other ghosts, so the swapped note
//! is still right. A changed number or a turned-round claim can also land on
//! something true by accident. Read a catch rate measured with these notes
//! as a lower bound, and look at the swapped names a check let through
//! before counting them as misses.
//!
//! Nothing here reads a file, a clock or a random source. Where there is a
//! choice (which number, which other ghost) it is taken from a hash of the
//! note, so the same note always gives the same output.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use regex::Regex;
use sha2::{Digest, Sha256};

use crate::names::{Found, Names};

/// The shortest and longest a note may be, in characters. The same limits
/// the note taker keeps (`distil`), so a mutated note is still a valid note.
const SHORTEST_NOTE: usize = 25;
const LONGEST_NOTE: usize = 400;

/// What was changed to make a note wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// One ghost's name replaced by another ghost's.
    SwapName,
    /// One number replaced by a clearly different one.
    ChangeNumber,
    /// The sense of the claim turned round ("can" to "cannot").
    Negate,
}

/// A wrong version of a correct note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutated {
    pub kind: Kind,
    /// The note as it was given.
    pub original: String,
    /// The wrong note.
    pub text: String,
}

/// Wrong versions of a correct note. Deterministic: the same note gives the
/// same output.
///
/// At most one `ChangeNumber` and one `Negate`, in that order. Names are not
/// swapped here: the name list holds items, maps and everyday words as well
/// as ghosts, and a ghost swapped for an item is nonsense, not a wrong note.
/// Use `mutations_within` with a pool of ghost names for that. `names` is
/// still needed, to leave alone a number that is part of a name.
pub fn mutations(note: &str, names: &Names) -> Vec<Mutated> {
    [change_number(note, names), negate(note)]
        .into_iter()
        .flatten()
        .collect()
}

/// As `mutations`, with a `SwapName` first when one can be made. `pool` is
/// the names that may stand in for each other, which the caller knows to be
/// of one sort (the ghosts). Only a mention of a pool name is swapped, and
/// only for another pool name that the note does not mention.
pub fn mutations_within(note: &str, names: &Names, pool: &[String]) -> Vec<Mutated> {
    let mut all: Vec<Mutated> = swap_name(note, names, pool).into_iter().collect();
    all.extend(mutations(note, names));
    all
}

/// A mutation, unless the text is unchanged or is no longer a valid note.
fn mutated(kind: Kind, note: &str, text: String) -> Option<Mutated> {
    let length = text.chars().count();
    if text == note || !(SHORTEST_NOTE..=LONGEST_NOTE).contains(&length) {
        return None;
    }
    Some(Mutated {
        kind,
        original: note.to_string(),
        text,
    })
}

/// A choice among `count` alternatives that depends only on the note and on
/// what is being chosen.
fn pick(note: &str, purpose: &str, count: usize) -> usize {
    let mut hasher = Sha256::new();
    hasher.update(purpose.as_bytes());
    hasher.update([0u8]);
    hasher.update(note.as_bytes());
    let digest = hasher.finalize();
    let mut first = [0u8; 8];
    first.copy_from_slice(&digest[..8]);
    (u64::from_be_bytes(first) % count as u64) as usize
}

/// Whether what comes next would be the first word of the note or of a
/// sentence, where a capital letter says nothing.
fn starts_sentence(before: &str) -> bool {
    let before = before.trim_end();
    before.is_empty() || before.ends_with(['.', '!', '?', ':', ';'])
}

/// The letters a text ends with.
fn last_word(text: &str) -> &str {
    let start = text
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphabetic())
        .last()
        .map_or(text.len(), |(index, _)| index);
    &text[start..]
}

/// The letters a text starts with.
fn first_word(text: &str) -> &str {
    let end = text
        .char_indices()
        .find(|(_, c)| !c.is_alphabetic())
        .map_or(text.len(), |(index, _)| index);
    &text[..end]
}

/// The word before a place in the text, when only spaces stand between.
fn word_before(before: &str) -> &str {
    if !before.ends_with(char::is_whitespace) {
        return "";
    }
    last_word(before.trim_end())
}

/// The word after a place in the text, when only spaces stand between.
fn word_after(after: &str) -> &str {
    if !after.starts_with(char::is_whitespace) {
        return "";
    }
    first_word(after.trim_start())
}

fn is_capitalised(word: &str) -> bool {
    word.chars().next().is_some_and(char::is_uppercase)
}

/// Whether a word is written all in capitals ("JINN"), which the text that
/// replaces it should then be too.
fn is_shouted(word: &str) -> bool {
    let letters: Vec<char> = word.chars().filter(|c| c.is_alphabetic()).collect();
    letters.len() > 1 && letters.iter().all(|c| c.is_uppercase())
}

// ---------------------------------------------------------------------------
// SwapName
// ---------------------------------------------------------------------------

/// One place a name is written, and what its replacement has to fit.
struct Mention {
    /// The name's own words, without a leading "the".
    start: usize,
    end: usize,
    shouted: bool,
    /// The article written before it: `Some(true)` for "an", `Some(false)`
    /// for "a".
    article: Option<bool>,
}

/// A name without its leading "The" ("The Mimic" is written "a Mimic" as
/// often as "the Mimic").
fn bare(name: &str) -> &str {
    match name.get(..4) {
        Some(article) if article.eq_ignore_ascii_case("the ") => name[4..].trim_start(),
        _ => name,
    }
}

/// Where a mention can be replaced, or `None` when it cannot be done
/// safely: written in lower case (the name list holds everyday words such
/// as "spirit" and "shade"), or as a plural or a short form, where another
/// name would not fit the grammar.
fn mention(note: &str, found: &Found) -> Option<Mention> {
    let written = &note[found.start..found.end];
    let name = bare(&found.name);
    let mut start = found.start;
    if name.len() != found.name.len() {
        if let Some(article) = written.get(..3).filter(|a| a.eq_ignore_ascii_case("the")) {
            let rest = written[article.len()..]
                .trim_start_matches(|c: char| c.is_whitespace() || c == '-');
            if rest.len() < written.len() - article.len() {
                start = found.end - rest.len();
            }
        }
    }
    let written = &note[start..found.end];
    if written.to_lowercase() != name.to_lowercase() || !is_capitalised(written) {
        return None;
    }
    let article = match word_before(&note[..start]).to_lowercase().as_str() {
        "a" => Some(false),
        "an" => Some(true),
        _ => None,
    };
    Some(Mention {
        start,
        end: found.end,
        shouted: is_shouted(written) && !is_shouted(name),
        article,
    })
}

fn starts_with_vowel(word: &str) -> bool {
    word.chars()
        .next()
        .is_some_and(|c| "aeiou".contains(c.to_ascii_lowercase()))
}

/// Whether `replacement` can stand where `name` stood without breaking the
/// grammar: "a Jinn" cannot become "a Oni", and "the Mimic copies" cannot
/// become "the Twins copies".
fn fits(replacement: &str, name: &str, mentions: &[Mention]) -> bool {
    let plural = |word: &str| word.to_lowercase().ends_with('s');
    plural(replacement) == plural(name)
        && mentions
            .iter()
            .filter_map(|mention| mention.article)
            .all(|an| starts_with_vowel(replacement) == an)
}

/// Replaces one pool name by another, everywhere the note writes it. A note
/// that said "Jinn" twice and was changed once would contradict itself, and
/// a check could catch that without knowing the game.
fn swap_name(note: &str, names: &Names, pool: &[String]) -> Option<Mutated> {
    let found = names.find(note);
    let pool: BTreeSet<&str> = pool
        .iter()
        .map(|name| names.canonical(name).unwrap_or(name.as_str()))
        .collect();
    let present: BTreeSet<&str> = found.iter().map(|hit| hit.name.as_str()).collect();

    let mut options: Vec<(Vec<Mention>, Vec<&str>)> = Vec::new();
    for &name in present.iter().filter(|name| pool.contains(*name)) {
        // Every mention must be replaceable, or the name is left alone.
        let mentions: Option<Vec<Mention>> = found
            .iter()
            .filter(|hit| hit.name == name)
            .map(|hit| mention(note, hit))
            .collect();
        let Some(mentions) = mentions else {
            continue;
        };
        let replacements: Vec<&str> = pool
            .iter()
            .copied()
            .filter(|other| !present.contains(other))
            .map(bare)
            .filter(|other| fits(other, bare(name), &mentions))
            .collect();
        if !replacements.is_empty() {
            options.push((mentions, replacements));
        }
    }
    if options.is_empty() {
        return None;
    }
    let (mentions, replacements) = &options[pick(note, "swap: which name", options.len())];
    let replacement = replacements[pick(note, "swap: which other", replacements.len())];

    let mut text = note.to_string();
    for mention in mentions.iter().rev() {
        let written = match mention.shouted {
            true => replacement.to_uppercase(),
            false => replacement.to_string(),
        };
        text.replace_range(mention.start..mention.end, &written);
    }
    mutated(Kind::SwapName, note, text)
}

// ---------------------------------------------------------------------------
// ChangeNumber
// ---------------------------------------------------------------------------

/// Words a number after them belongs to: "tier 2" is the name of a thing,
/// not an amount, and "tier 6" is not a wrong fact but a thing that does
/// not exist.
const LABELS: &[&str] = &[
    "tier", "tiers", "level", "levels", "lvl", "emf", "stage", "step", "phase", "version", "patch",
    "update", "slot", "number", "rule", "part", "chapter", "room", "floor", "day", "week",
    "option", "type", "mode", "act", "wave", "round", "player", "grade", "rank", "prestige",
    "upgrade",
];

/// Units written straight after a number ("3m", "5s", "2x").
const UNITS: &[&str] = &[
    "m", "s", "ms", "cm", "km", "min", "mins", "sec", "secs", "h", "hr", "hrs", "x",
];

fn number_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"\d+(?:\.\d+)?").expect("the number pattern is valid"))
}

/// Whether the number at `start` follows a label word, or carries on a list
/// that does ("tier 2 and 3"). `labelled_end` is where the last number that
/// followed a label ended.
fn follows_label(note: &str, start: usize, labelled_end: Option<usize>) -> bool {
    let before = &note[..start];
    if !before.ends_with(char::is_whitespace) {
        return false;
    }
    let head = before.trim_end();
    let written = last_word(head);
    let word = written.to_lowercase();
    if LABELS.contains(&word.as_str()) {
        return true;
    }
    let joined = matches!(word.as_str(), "and" | "or" | "to") || head.ends_with(',');
    let rest = head[..head.len() - written.len()]
        .trim_end()
        .trim_end_matches(',');
    joined && labelled_end == Some(rest.len())
}

/// Whether the number in `start..end` is plainly an amount: not part of a
/// name, a range, a date, a version or a code, and not next to a capital
/// word that could be a name the list does not know.
fn is_plain_amount(note: &str, start: usize, end: usize, found: &[Found]) -> bool {
    let (before, written, after) = (&note[..start], &note[start..end], &note[end..]);

    if found.iter().any(|hit| start < hit.end && end > hit.start) {
        return false;
    }

    // What the number is joined to on the left ("T2", "3-5", "1,000", "#4").
    match before.chars().last() {
        None => {}
        Some(c) if c.is_whitespace() => {}
        Some(c) if "(~$+\"[<>=\u{a3}\u{20ac}".contains(c) => {}
        Some(_) => return false,
    }
    let head = before.trim_end();
    let word = word_before(before);
    if is_capitalised(word) && !starts_sentence(&head[..head.len() - word.len()]) {
        return false;
    }

    // What it is joined to on the right.
    let mut rest = after.chars();
    match rest.next() {
        None | Some('%') => {}
        Some(c) if c.is_whitespace() => {
            let next = after.trim_start();
            if is_capitalised(next) {
                return false;
            }
            // "6 tanglewood" is the house, however it is written.
            let at = note.len() - next.len();
            let names_it =
                |hit: &Found| hit.start == at && hit.name.starts_with(&format!("{written} "));
            if found.iter().any(names_it) {
                return false;
            }
        }
        Some('.') | Some(',') => {
            if rest.next().is_some_and(|c| c.is_ascii_digit()) {
                return false;
            }
        }
        Some(c) if c.is_alphabetic() => {
            let unit = first_word(after);
            let then = after[unit.len()..].chars().next();
            if !UNITS.contains(&unit.to_lowercase().as_str())
                || then.is_some_and(|c| c.is_alphanumeric() || c == '-')
            {
                return false;
            }
        }
        Some(c) if ")];!?\"".contains(c) => {}
        Some(_) => return false,
    }
    true
}

/// Which way a number may move and still make the note wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bound {
    Either,
    /// After "more than": "more than 9 m" follows from nothing the note
    /// said, but is true whenever "more than 3 m" is not contradicted, so
    /// only a smaller number is clearly a different claim.
    Smaller,
    /// After "below" or "within": only a larger number.
    Larger,
}

const BEFORE_A_FLOOR: &[&str] = &[
    "more than",
    "further than",
    "farther than",
    "greater than",
    "higher than",
    "longer than",
    "above",
    "over",
    "beyond",
];

const BEFORE_A_CEILING: &[&str] = &[
    "below",
    "under",
    "less than",
    "fewer than",
    "lower than",
    "shorter than",
    "closer than",
    "within",
    "inside",
];

/// Limits that say too little for any other number to be clearly wrong.
const BEFORE_A_LOOSE_LIMIT: &[&str] = &[
    "at least",
    "at most",
    "up to",
    "no more than",
    "no less than",
    "no fewer than",
    "not more than",
    "not less than",
    "a minimum of",
    "a maximum of",
    "minimum",
    "maximum",
];

const AFTER_A_LOOSE_LIMIT: &[&str] = &[
    " or more",
    " or less",
    " or fewer",
    " or higher",
    " or lower",
    " or closer",
    " or further",
    " or above",
    " or below",
];

/// Which way the number after `before` may move, or `None` when the words
/// round it make every other number doubtful.
fn bound(before: &str, after: &str) -> Option<Bound> {
    let mut before = before.trim_end().to_lowercase();
    for vague in ["about", "around", "roughly"] {
        if let Some(rest) = before.strip_suffix(vague) {
            before = rest.trim_end().to_string();
        }
    }
    let ends_with = |phrases: &[&str]| {
        phrases.iter().any(|phrase| {
            before
                .strip_suffix(phrase)
                .is_some_and(|rest| !rest.ends_with(char::is_alphabetic))
        })
    };
    let soon: String = after.chars().take(24).collect::<String>().to_lowercase();
    if ends_with(BEFORE_A_LOOSE_LIMIT) || AFTER_A_LOOSE_LIMIT.iter().any(|p| soon.contains(p)) {
        return None;
    }
    if ends_with(BEFORE_A_FLOOR) {
        return Some(Bound::Smaller);
    }
    if ends_with(BEFORE_A_CEILING) {
        return Some(Bound::Larger);
    }
    Some(Bound::Either)
}

/// Clearly different ways to write a number: never equal, never negative or
/// nought, never within 20 percent, with the same count of decimal places.
/// A share of a whole stays a share of a whole (no "150%" from "50%").
/// `word_follows`: a full word comes after ("3 minutes"), so the number
/// never changes to or from one, which would need "minute".
fn other_values(written: &str, percent: bool, bound: Bound, word_follows: bool) -> Vec<String> {
    let (whole, fraction) = written.split_once('.').unwrap_or((written, ""));
    let places = fraction.len();
    if (whole.len() > 1 && whole.starts_with('0')) || places > 3 {
        return Vec::new();
    }
    let Ok(value) = format!("{whole}{fraction}").parse::<u64>() else {
        return Vec::new();
    };
    if value > 1_000_000_000 {
        return Vec::new();
    }
    // A year is a date, not an amount.
    if places == 0 && !percent && (1900..=2100).contains(&value) {
        return Vec::new();
    }
    let one = 10u64.pow(places as u32);
    let hundred = 100 * one;
    if word_follows && value == one {
        return Vec::new();
    }
    let allowed = |other: &u64| {
        let other = *other;
        other > 0
            && 5 * other.abs_diff(value) > value
            && !(percent && value <= hundred && other > hundred)
            && !(word_follows && other == one)
            && match bound {
                Bound::Either => true,
                Bound::Smaller => other < value,
                Bound::Larger => other > value,
            }
    };

    let mut others: Vec<u64> = Vec::new();
    if value == 0 {
        others = match percent {
            true => vec![50 * one, 25 * one],
            false => vec![5 * one, 10 * one],
        };
    } else {
        others.extend([value * 3, value * 2]);
        // Only where the sum comes out even, so "3" never becomes "1.5".
        for (times, over) in [(1, 2), (3, 10), (1, 3), (1, 5)] {
            if (value * times) % over == 0 {
                others.push(value * times / over);
            }
        }
        others.retain(allowed);
        if others.is_empty() {
            others.extend([value.div_ceil(2), value.div_ceil(3)]);
        }
    }
    others.retain(allowed);
    others.dedup();
    others
        .into_iter()
        .map(|other| match places {
            0 => other.to_string(),
            _ => format!("{}.{:0places$}", other / one, other % one),
        })
        .collect()
}

/// Replaces one number by a clearly different one. The unit and any percent
/// sign are not touched: only the digits change.
fn change_number(note: &str, names: &Names) -> Option<Mutated> {
    let found = names.find(note);
    let mut options: Vec<(usize, usize, Vec<String>)> = Vec::new();
    let mut labelled_end = None;
    for number in number_pattern().find_iter(note) {
        let (start, end) = (number.start(), number.end());
        if follows_label(note, start, labelled_end) {
            labelled_end = Some(end);
            continue;
        }
        if !is_plain_amount(note, start, end, &found) {
            continue;
        }
        let Some(bound) = bound(&note[..start], &note[end..]) else {
            continue;
        };
        let unit = word_after(&note[end..]);
        let word_follows = !unit.is_empty() && !UNITS.contains(&unit.to_lowercase().as_str());
        let after = note[end..].trim_start();
        let percent = after.starts_with('%') || first_word(after).eq_ignore_ascii_case("percent");
        let others = other_values(number.as_str(), percent, bound, word_follows);
        if !others.is_empty() {
            options.push((start, end, others));
        }
    }
    if options.is_empty() {
        return None;
    }
    let (start, end, others) = &options[pick(note, "number: which", options.len())];
    let other = &others[pick(note, "number: what", others.len())];
    let mut text = note.to_string();
    text.replace_range(*start..*end, other);
    mutated(Kind::ChangeNumber, note, text)
}

// ---------------------------------------------------------------------------
// Negate
// ---------------------------------------------------------------------------

/// What must hold around a word before it is rewritten.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Guard {
    /// Nothing more than the checks every rewrite gets.
    Free,
    /// "can" to "cannot": a verb must follow, and the claim must not be a
    /// question or already hold a negative ("can never", "can only").
    Helper,
    /// As `Helper`, and "does" must not be the verb itself ("does this").
    Does,
    /// "cannot" to "can": not "is not only ... but also", and not where the
    /// rest of the sentence needs the negative ("does not leave any").
    Negative,
    /// "never" to "always": not where the rest of the sentence needs the
    /// negative ("never ... at all").
    Never,
    /// "more" and "less": not "no more", "once more", "more or less".
    Amount,
}

/// The rewrites, in the order they are tried. Within a group the longer
/// forms come first, so "cannot" is not read as "can".
const REWRITES: &[&[(&str, &str, Guard)]] = &[
    &[
        ("cannot", "can", Guard::Negative),
        ("can't", "can", Guard::Negative),
        ("can not", "can", Guard::Negative),
        ("can", "cannot", Guard::Helper),
    ],
    &[
        ("does not", "does", Guard::Negative),
        ("doesn't", "does", Guard::Negative),
        ("does", "does not", Guard::Does),
    ],
    &[
        ("is not", "is", Guard::Negative),
        ("isn't", "is", Guard::Negative),
        ("is", "is not", Guard::Helper),
    ],
    &[
        ("will not", "will", Guard::Negative),
        ("won't", "will", Guard::Negative),
        ("will", "will not", Guard::Helper),
    ],
    &[
        ("never", "always", Guard::Never),
        ("always", "never", Guard::Free),
    ],
    &[
        ("faster", "slower", Guard::Free),
        ("slower", "faster", Guard::Free),
    ],
    &[
        ("more", "less", Guard::Amount),
        ("less", "more", Guard::Amount),
    ],
    &[
        ("before", "after", Guard::Free),
        ("after", "before", Guard::Free),
    ],
    &[
        ("rules out", "confirms", Guard::Free),
        ("confirms", "rules out", Guard::Free),
    ],
];

/// Words after "can", "is", "does" or "will" that make "not" the wrong way
/// to turn the claim round.
const NOT_AFTER_HELPER: &[&str] = &[
    "not", "no", "never", "only", "also", "still", "even", "always", "just",
    // Words that cannot start what the helper helps: "as far as you can
    // before the hunt", "can and will".
    "before", "after", "when", "while", "until", "and", "or", "to", "in", "on", "at", "if",
];

/// Words that only sit well in a negative sentence: "does not leave any
/// footprints" cannot become "does leave any footprints".
const NEEDS_A_NEGATIVE: &[&str] = &[
    "any", "anymore", "either", "yet", "ever", "anything", "anyone", "anybody", "anywhere",
];

/// Words that open a condition. "If the ghost is not a Demon, use Incense
/// early" is different advice, not clearly wrong advice.
const CONDITIONS: &[&str] = &[
    "if", "when", "whenever", "whether", "where", "while", "unless",
];

fn lower_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphabetic())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether the rest of the sentence holds a word that needs the negative
/// about to be taken away.
fn needs_a_negative(after: &str) -> bool {
    let sentence = after.split(['.', '!', '?']).next().unwrap_or("");
    let words = lower_words(sentence);
    words
        .iter()
        .any(|word| NEEDS_A_NEGATIVE.contains(&word.as_str()))
        || words
            .windows(2)
            .any(|pair| pair[0] == "at" && pair[1] == "all")
}

/// Whether a condition word comes earlier in the same clause.
fn in_a_condition(before: &str) -> bool {
    let clause = before
        .rsplit([',', ';', ':', '.', '!', '?'])
        .next()
        .unwrap_or("");
    lower_words(clause)
        .iter()
        .any(|word| CONDITIONS.contains(&word.as_str()))
}

/// Whether the helper closes a comparison: "as far as you can", "as much
/// as it can".
fn closes_a_comparison(before: &str) -> bool {
    let words = lower_words(before);
    words.iter().rev().take(3).any(|word| word == "as")
}

/// Words after "does" that show it is the verb itself, where "does not"
/// would not be English.
const NOT_AFTER_DOES: &[&str] = &[
    "this",
    "that",
    "these",
    "those",
    "it",
    "so",
    "the",
    "a",
    "an",
    "its",
    "their",
    "his",
    "her",
    "nothing",
    "something",
    "anything",
    "everything",
    "more",
    "less",
    "damage",
    "well",
    "too",
    "and",
    "or",
    "when",
    "if",
    "with",
    "in",
    "on",
    "at",
    "to",
    "for",
];

fn rewrite_patterns() -> &'static [Regex] {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        REWRITES
            .iter()
            .map(|group| {
                let forms: Vec<String> = group
                    .iter()
                    .map(|(form, _, _)| form.replace(' ', r"\s+").replace('\'', "['\u{2019}]"))
                    .collect();
                Regex::new(&format!(r"(?i)\b(?:{})\b", forms.join("|")))
                    .expect("the rewrite patterns are valid")
            })
            .collect()
    })
}

/// Whether the word in `start..end` may be rewritten under `guard`.
fn may_rewrite(note: &str, start: usize, end: usize, guard: Guard) -> bool {
    let (before, after) = (&note[..start], &note[end..]);
    // Part of a longer word: "can't" seen as "can", "after-effect".
    let joined = |c: char| c == '\'' || c == '\u{2019}' || c == '-';
    if before.ends_with(joined) || after.starts_with(joined) {
        return false;
    }
    let previous = word_before(before).to_lowercase();
    let next = word_after(after).to_lowercase();
    let helper = !next.is_empty()
        && !NOT_AFTER_HELPER.contains(&next.as_str())
        && !starts_sentence(before)
        && !in_a_condition(before)
        && !closes_a_comparison(before);
    match guard {
        Guard::Free => true,
        Guard::Helper => helper,
        Guard::Does => helper && !NOT_AFTER_DOES.contains(&next.as_str()),
        Guard::Negative => {
            next != "only"
                && !starts_sentence(before)
                && !in_a_condition(before)
                && !needs_a_negative(after)
        }
        Guard::Never => !needs_a_negative(after),
        Guard::Amount => {
            !next.is_empty()
                && !matches!(next.as_str(), "or" | "and")
                && !matches!(previous.as_str(), "no" | "any" | "once" | "or" | "the")
        }
    }
}

/// The replacement written the way the original was: "Never" gives
/// "Always", "NEVER" gives "ALWAYS".
fn in_the_case_of(written: &str, replacement: &str) -> String {
    if is_shouted(written) {
        return replacement.to_uppercase();
    }
    if !is_capitalised(written) {
        return replacement.to_string();
    }
    let mut letters = replacement.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

/// Turns the claim round with exactly one rewrite: the first group in
/// `REWRITES` that has a safe match, at its first safe match in the note.
fn negate(note: &str) -> Option<Mutated> {
    for (group, pattern) in REWRITES.iter().zip(rewrite_patterns()) {
        for hit in pattern.find_iter(note) {
            let written = hit.as_str();
            let plain = written
                .to_lowercase()
                .replace('\u{2019}', "'")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let Some(&(_, replacement, guard)) = group.iter().find(|(form, _, _)| *form == plain)
            else {
                continue;
            };
            if !may_rewrite(note, hit.start(), hit.end(), guard) {
                continue;
            }
            let mut text = note.to_string();
            text.replace_range(hit.range(), &in_the_case_of(written, replacement));
            return mutated(Kind::Negate, note, text);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPIRIT: &str = "A Spirit cannot hunt until 3 minutes after Incense.";
    const JINN: &str = "A Jinn speeds up when it is more than 3 m away with the breaker on.";

    fn list(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    /// A name list like the real one: ghosts, items, maps, and the everyday
    /// words the wiki also has pages for.
    fn game() -> Names {
        Names::build(
            &list(&[
                "6 Tanglewood Drive",
                "10 Ridgeview Court",
                "Incense",
                "Crucifix",
                "Spirit Box",
                "Parabolic Microphone",
                "Hunt",
                "Sanity",
                "Truck",
                "Salt",
                "Banshee",
                "Demon",
                "Jinn",
                "Oni",
                "Shade",
                "Spirit",
                "The Mimic",
                "The Twins",
            ]),
            &[],
        )
    }

    fn ghosts() -> Vec<String> {
        list(&[
            "Banshee",
            "Demon",
            "Jinn",
            "Oni",
            "Shade",
            "Spirit",
            "The Mimic",
            "The Twins",
        ])
    }

    fn of_kind(all: &[Mutated], kind: Kind) -> Option<String> {
        let mut matching = all.iter().filter(|mutated| mutated.kind == kind);
        let first = matching.next().map(|mutated| mutated.text.clone());
        assert!(matching.next().is_none(), "more than one {kind:?}");
        first
    }

    fn number(note: &str) -> Option<String> {
        of_kind(&mutations(note, &game()), Kind::ChangeNumber)
    }

    fn negated(note: &str) -> Option<String> {
        of_kind(&mutations(note, &game()), Kind::Negate)
    }

    fn swapped(note: &str) -> Option<String> {
        of_kind(&mutations_within(note, &game(), &ghosts()), Kind::SwapName)
    }

    /// What stands in `text` where `note` had the text between `before` and
    /// `after`.
    fn middle<'a>(text: &'a str, before: &str, after: &str) -> &'a str {
        text.strip_prefix(before)
            .and_then(|rest| rest.strip_suffix(after))
            .unwrap_or_else(|| panic!("{text:?} changed outside the expected place"))
    }

    #[test]
    fn a_cannot_becomes_a_can() {
        assert_eq!(
            negated(SPIRIT).as_deref(),
            Some("A Spirit can hunt until 3 minutes after Incense.")
        );
    }

    #[test]
    fn an_is_becomes_an_is_not() {
        assert_eq!(
            negated("A Jinn is faster at range with the breaker on.").as_deref(),
            Some("A Jinn is not faster at range with the breaker on.")
        );
    }

    #[test]
    fn a_condition_is_not_negated() {
        // "when it is not more than 3 m away" is a different condition, not
        // a clearly wrong one; the amount is turned round instead.
        assert_eq!(
            negated(JINN).as_deref(),
            Some("A Jinn speeds up when it is less than 3 m away with the breaker on.")
        );
        for note in [
            "If the ghost is a Demon, use Incense early.",
            "If the ghost is not a Demon, save the Incense.",
            "Hide whenever the ghost can see you clearly.",
            "Leave the house unless it does not hunt early.",
        ] {
            assert_eq!(negated(note), None, "{note}");
        }
        // The claim that follows the condition can be.
        assert_eq!(
            negated("When the breaker is on, a Jinn is quick at range.").as_deref(),
            Some("When the breaker is on, a Jinn is not quick at range.")
        );
    }

    #[test]
    fn a_rewrite_that_would_break_the_grammar_is_not_made() {
        // Not "as you cannot before the hunt starts".
        assert_eq!(
            negated("Run as far as you can before the hunt starts.").as_deref(),
            Some("Run as far as you can after the hunt starts.")
        );
        // Not "does leave any footprints".
        assert_eq!(negated("A Wraith does not leave any footprints."), None);
        assert_eq!(negated("The ghost never hunts at all above 50%."), None);
        assert_eq!(negated("A Shade won't hunt near anyone, ever."), None);
        // Not "cannot and will".
        assert_eq!(
            negated("The ghost can and will hunt you in the dark.").as_deref(),
            Some("The ghost can and will not hunt you in the dark.")
        );
    }

    #[test]
    fn each_rewrite_works_in_both_directions() {
        for (note, wrong) in [
            (
                "A Banshee can hunt at any sanity.",
                "A Banshee cannot hunt at any sanity.",
            ),
            (
                "The ghost can't open the exit door.",
                "The ghost can open the exit door.",
            ),
            (
                "The ghost can\u{2019}t open the exit door.",
                "The ghost can open the exit door.",
            ),
            (
                "A Shade does not hunt near a group.",
                "A Shade does hunt near a group.",
            ),
            (
                "The breaker does change how it moves.",
                "The breaker does not change how it moves.",
            ),
            (
                "Salt isn't stepped in by a Wraith.",
                "Salt is stepped in by a Wraith.",
            ),
            (
                "The ghost will not leave its room early.",
                "The ghost will leave its room early.",
            ),
            (
                "The ghost won't leave its room early.",
                "The ghost will leave its room early.",
            ),
            (
                "The ghost will leave its room early.",
                "The ghost will not leave its room early.",
            ),
            (
                "Never stand still when a Demon hunts.",
                "Always stand still when a Demon hunts.",
            ),
            (
                "Players should always hide behind doors.",
                "Players should never hide behind doors.",
            ),
            (
                "A Revenant moves faster when it sees you.",
                "A Revenant moves slower when it sees you.",
            ),
            (
                "A Revenant moves slower when you hide well.",
                "A Revenant moves faster when you hide well.",
            ),
            (
                "A Demon hunts more often than other ghosts.",
                "A Demon hunts less often than other ghosts.",
            ),
            (
                "A Shade shows less activity near players.",
                "A Shade shows more activity near players.",
            ),
            (
                "Light the Incense before the hunt starts.",
                "Light the Incense after the hunt starts.",
            ),
            (
                "Take the photo after the ghost event ends.",
                "Take the photo before the ghost event ends.",
            ),
            (
                "A step in the Salt rules out the Wraith.",
                "A step in the Salt confirms the Wraith.",
            ),
            (
                "Freezing breath indoors confirms a Hantu.",
                "Freezing breath indoors rules out a Hantu.",
            ),
        ] {
            assert_eq!(negated(note).as_deref(), Some(wrong), "{note}");
        }
    }

    #[test]
    fn only_one_rewrite_is_applied_and_the_earlier_rule_wins() {
        // "can" comes before "more" and "after" in the list of rewrites.
        assert_eq!(
            negated("It can hunt more often after the breaker is turned off.").as_deref(),
            Some("It cannot hunt more often after the breaker is turned off.")
        );
    }

    #[test]
    fn a_doubtful_rewrite_is_passed_over_for_a_safe_one() {
        // "does this" is not "does not this"; "is off" can be turned round.
        assert_eq!(
            negated("The ghost does this often, and the breaker is off.").as_deref(),
            Some("The ghost does this often, and the breaker is not off.")
        );
        // "can only" is not "cannot only".
        assert_eq!(
            negated("A Shade can only hunt below 35%, and never near a group.").as_deref(),
            Some("A Shade can only hunt below 35%, and always near a group.")
        );
        // A question is not a claim.
        assert_eq!(
            negated("Is the breaker on? Then a Jinn moves faster at range.").as_deref(),
            Some("Is the breaker on? Then a Jinn moves slower at range.")
        );
    }

    #[test]
    fn a_note_with_nothing_to_turn_round_is_not_negated() {
        assert_eq!(
            negated("Keep the lights on so your sanity stays high."),
            None
        );
        assert_eq!(negated("There is no more to it, once more or less."), None);
        // Words that only hold a rewrite word inside them.
        assert_eq!(
            negated("Unless canned, this island morel lesson beforehand."),
            None
        );
    }

    #[test]
    fn a_rewrite_keeps_the_capital_letters() {
        assert_eq!(
            negated("A ghost NEVER hunts above 50% average sanity.").as_deref(),
            Some("A ghost ALWAYS hunts above 50% average sanity.")
        );
        assert_eq!(
            negated("Before a hunt starts, the lights flicker.").as_deref(),
            Some("After a hunt starts, the lights flicker.")
        );
    }

    #[test]
    fn a_number_is_changed_to_a_clearly_different_one() {
        let wrong = number(SPIRIT).unwrap();
        let minutes = middle(
            &wrong,
            "A Spirit cannot hunt until ",
            " minutes after Incense.",
        );
        assert!(["9", "6"].contains(&minutes), "{minutes}");

        let wrong = number(JINN).unwrap();
        let metres = middle(
            &wrong,
            "A Jinn speeds up when it is more than ",
            " m away with the breaker on.",
        );
        // After "more than" only a smaller number is clearly wrong.
        assert_eq!(metres, "1");
    }

    #[test]
    fn a_percent_sign_and_a_unit_are_kept() {
        let wrong = number("A ghost may hunt once average sanity is below 50%.").unwrap();
        let share = middle(
            &wrong,
            "A ghost may hunt once average sanity is below ",
            "%.",
        );
        // After "below" only a larger number is clearly wrong.
        assert_eq!(share, "100");

        let wrong = number("The Incense works within 6m of the ghost.").unwrap();
        let metres = middle(&wrong, "The Incense works within ", "m of the ghost.");
        assert!(["18", "12"].contains(&metres), "{metres}");

        let wrong = number("A ghost may hunt once average sanity reaches 50%.").unwrap();
        let share = middle(
            &wrong,
            "A ghost may hunt once average sanity reaches ",
            "%.",
        );
        assert!(["100", "25", "15", "10"].contains(&share), "{share}");

        let wrong = number("A Revenant moves at 1.0 m/s when it sees nobody.").unwrap();
        let speed = middle(&wrong, "A Revenant moves at ", " m/s when it sees nobody.");
        assert!(
            ["3.0", "2.0", "0.5", "0.3", "0.2"].contains(&speed),
            "{speed}"
        );
    }

    #[test]
    fn no_value_is_equal_negative_nought_or_within_a_fifth() {
        for written in [
            "0", "1", "2", "3", "7", "10", "50", "67", "75", "99", "100", "180", "0.5", "1.7",
            "2.5", "12.75",
        ] {
            for percent in [false, true] {
                let others = other_values(written, percent, Bound::Either, false);
                assert!(!others.is_empty(), "{written}");
                for (bound, word_follows) in [
                    (Bound::Smaller, false),
                    (Bound::Larger, false),
                    (Bound::Either, true),
                ] {
                    for other in other_values(written, percent, bound, word_follows) {
                        let other: f64 = other.parse().unwrap();
                        let value: f64 = written.parse().unwrap();
                        assert!(bound != Bound::Smaller || other < value, "{written}");
                        assert!(bound != Bound::Larger || other > value, "{written}");
                        assert!(!word_follows || (other != 1.0 && value != 1.0), "{written}");
                    }
                }
                let value: f64 = written.parse().unwrap();
                for other in &others {
                    assert_eq!(
                        other.split_once('.').map(|(_, f)| f.len()),
                        written.split_once('.').map(|(_, f)| f.len()),
                        "{written} to {other}"
                    );
                    let other: f64 = other.parse().unwrap();
                    assert!(other > 0.0, "{written} to {other}");
                    assert!((other - value).abs() > value * 0.2, "{written} to {other}");
                    if percent && value <= 100.0 {
                        assert!(other <= 100.0, "{written}% to {other}%");
                    }
                }
            }
        }
    }

    #[test]
    fn a_number_that_is_not_an_amount_is_left_alone() {
        for note in [
            "Use a tier 2 Crucifix to stop a hunt early.",
            "Tier 3 Incense stops the ghost in place.",
            "Bring tier 2 and 3 items when playing alone.",
            "EMF 5 is one of the evidence types to find.",
            "A level 5 reading on the EMF Reader is evidence.",
            "6 Tanglewood Drive is the smallest map there is.",
            "The house at 6 tanglewood drive is good for new players.",
            "Learn the game on 6 Tanglewood before larger maps.",
            "10 ridgeview court has a garage and a basement.",
            "Place 3 Crucifixes around the ghost room.",
            "The ghost event lasts 3-5 seconds on this map.",
            "A T2 lighter lights Incense without a wait.",
            "The cursed items were reworked in 2023 for all maps.",
            "This changed in version 0.9.1 of the game.",
            "The reward is 1,000 dollars for a perfect game.",
            "It is the 2nd ghost that can change its room.",
            "The hunt starts at 12:30 on the truck clock.",
            "A Spirit cannot hunt until three minutes after Incense.",
        ] {
            assert_eq!(number(note), None, "{note}");
        }
    }

    #[test]
    fn a_number_never_changes_to_or_from_one_before_a_full_word() {
        // Not "1 minutes", and not "3 minute".
        assert_eq!(number("The ghost waits 1 minute between its hunts."), None);
        for note in [
            "The ghost waits 2 minutes between its hunts.",
            "The ghost waits 3 minutes between its hunts.",
            "The ghost waits 5 seconds between its steps.",
        ] {
            let wrong = number(note).unwrap();
            assert!(!wrong.contains(" 1 "), "{wrong}");
        }
        // A short unit and a percent sign read the same either way.
        assert!(number("The ghost must be within 1 m of the player.").is_some());
        assert!(number("The chance of a hunt goes up by 1% each time.").is_some());
    }

    #[test]
    fn a_number_under_a_loose_limit_is_left_alone() {
        for note in [
            "Stay at least 3 m away from the ghost room.",
            "A hunt lasts at most 60 seconds on this map.",
            "The ghost can roam up to 3 rooms from its own.",
            "Carry no more than 3 items into the house.",
            "Wait no less than 20 seconds before moving.",
            "It hunts at 50% sanity or less on this map.",
            "There is nothing more than 0 m away from itself.",
        ] {
            assert_eq!(number(note), None, "{note}");
        }
    }

    #[test]
    fn a_number_under_a_limit_only_moves_the_way_that_is_wrong() {
        for (note, before, after, allowed) in [
            (
                "It is faster when further than 6 m away.",
                "It is faster when further than ",
                " m away.",
                &["3", "2"][..],
            ),
            (
                "It may hunt when sanity is above 40% here.",
                "It may hunt when sanity is above ",
                "% here.",
                &["20", "12", "8"][..],
            ),
            (
                "The hunt lasts over 30 seconds on this map.",
                "The hunt lasts over ",
                " seconds on this map.",
                &["15", "9", "10", "6"][..],
            ),
            (
                "It may hunt when sanity is under 40% here.",
                "It may hunt when sanity is under ",
                "% here.",
                &["80"][..],
            ),
            (
                "It hears you from less than 9 m away.",
                "It hears you from less than ",
                " m away.",
                &["27", "18"][..],
            ),
        ] {
            let wrong = number(note).unwrap();
            let value = middle(&wrong, before, after);
            assert!(allowed.contains(&value), "{note}: {value}");
        }
    }

    #[test]
    fn a_house_number_before_a_short_name_is_left_alone() {
        let names = Names::build(
            &list(&["6 Tanglewood Drive"]),
            &[crate::game::NameAliases {
                name: "6 Tanglewood Drive".into(),
                aliases: list(&["tanglewood"]),
            }],
        );
        let note = "The house at 6 tanglewood is good for new players.";
        assert_eq!(of_kind(&mutations(note, &names), Kind::ChangeNumber), None);
        // The same words about something that is not the house do change.
        let note = "The house has 6 rooms and is good for new players.";
        assert!(of_kind(&mutations(note, &names), Kind::ChangeNumber).is_some());
    }

    #[test]
    fn an_amount_beside_a_protected_number_can_still_change() {
        let wrong = number("A tier 2 Crucifix covers 4 metres around it.").unwrap();
        let metres = middle(&wrong, "A tier 2 Crucifix covers ", " metres around it.");
        assert!(["12", "8", "2"].contains(&metres), "{metres}");
    }

    #[test]
    fn a_ghost_is_swapped_for_another_ghost() {
        let wrong = swapped(JINN).unwrap();
        let ghost = middle(
            &wrong,
            "A ",
            " speeds up when it is more than 3 m away with the breaker on.",
        );
        // Not "Oni" after "A", and not "Twins" before "speeds".
        assert!(
            ["Banshee", "Demon", "Shade", "Spirit", "Mimic"].contains(&ghost),
            "{ghost}"
        );
    }

    #[test]
    fn an_item_is_never_swapped_and_never_swapped_in() {
        // Incense is a name, but not one of the pool.
        assert_eq!(
            swapped("Incense stops a hunt for 90 seconds at most."),
            None
        );
        for note in [SPIRIT, JINN, "The Mimic's orbs show near the ghost room."] {
            let wrong = swapped(note).unwrap();
            let names = game();
            let pool = ghosts();
            for hit in names.find(&wrong) {
                let was_there = names.find(note).iter().any(|old| old.name == hit.name);
                assert!(was_there || pool.contains(&hit.name), "{wrong}");
            }
            assert!(wrong.contains("Incense") == note.contains("Incense"));
        }
    }

    #[test]
    fn names_are_not_swapped_without_a_pool() {
        for note in [SPIRIT, JINN] {
            let all = mutations(note, &game());
            assert_eq!(of_kind(&all, Kind::SwapName), None);
            assert_eq!(
                of_kind(&mutations_within(note, &game(), &[]), Kind::SwapName),
                None
            );
        }
    }

    #[test]
    fn an_everyday_word_in_lower_case_is_not_swapped() {
        assert_eq!(
            swapped("Wait in the truck until the hunt ends and the spirit leaves."),
            None
        );
        assert_eq!(
            swapped("Stand in the shade of the tree near the camp."),
            None
        );
    }

    #[test]
    fn a_name_inside_a_longer_word_is_not_swapped() {
        assert_eq!(
            swapped("Demonic Onions and Spiritual Shades of Jinnah are not names."),
            None
        );
    }

    #[test]
    fn a_plural_is_skipped_rather_than_written_wrongly() {
        assert_eq!(
            swapped("Banshees scream into the Parabolic Microphone."),
            None
        );
        // One mention cannot be swapped, so the other is left alone too.
        assert_eq!(
            swapped("A Banshee sings, and Banshees scream into the microphone."),
            None
        );
    }

    #[test]
    fn a_possessive_ending_and_a_leading_the_are_kept() {
        let wrong = swapped("The Mimic's orbs show near the ghost room.").unwrap();
        let ghost = middle(&wrong, "The ", "'s orbs show near the ghost room.");
        assert!(
            ["Banshee", "Demon", "Jinn", "Oni", "Shade", "Spirit"].contains(&ghost),
            "{ghost}"
        );
    }

    #[test]
    fn every_mention_of_the_swapped_ghost_is_changed() {
        let note = "A Jinn is fast at range, but the Jinn slows down near you.";
        let wrong = swapped(note).unwrap();
        assert!(!wrong.contains("Jinn"), "{wrong}");
        let ghost = middle(&wrong, "A ", &wrong[wrong.find(" is fast").unwrap()..]);
        assert_eq!(
            wrong,
            format!("A {ghost} is fast at range, but the {ghost} slows down near you.")
        );
    }

    #[test]
    fn the_new_ghost_is_one_the_note_does_not_mention() {
        let names = game();
        let pool = list(&["Jinn", "Demon", "Banshee"]);
        let note = "A Jinn is not like a Demon: it is tied to the breaker.";
        let all = mutations_within(note, &names, &pool);
        let wrong = of_kind(&all, Kind::SwapName).unwrap();
        assert_eq!(wrong.matches("Banshee").count(), 1, "{wrong}");
        assert_eq!(
            wrong.matches("Jinn").count() + wrong.matches("Demon").count(),
            1,
            "{wrong}"
        );
        // With nothing else in the pool there is nothing to swap in.
        let pool = list(&["Jinn", "Demon"]);
        let all = mutations_within(note, &names, &pool);
        assert_eq!(of_kind(&all, Kind::SwapName), None);
    }

    #[test]
    fn a_name_in_capitals_is_swapped_in_capitals() {
        let names = game();
        let pool = list(&["Jinn", "Demon"]);
        let all = mutations_within(
            "The JINN needs the breaker on to use its power.",
            &names,
            &pool,
        );
        assert_eq!(
            of_kind(&all, Kind::SwapName).as_deref(),
            Some("The DEMON needs the breaker on to use its power.")
        );
    }

    #[test]
    fn the_same_note_always_gives_the_same_output() {
        let names = game();
        let pool = ghosts();
        for note in [
            SPIRIT,
            JINN,
            "A Demon can hunt at 70% sanity, 20% more than 50%, after 60 seconds.",
        ] {
            let first = mutations_within(note, &names, &pool);
            for _ in 0..5 {
                assert_eq!(mutations_within(note, &names, &pool), first);
            }
            // The pool's order does not matter either.
            let mut turned = pool.clone();
            turned.reverse();
            assert_eq!(mutations_within(note, &names, &turned), first);
            assert_eq!(mutations(note, &names), first[1..]);
        }
    }

    #[test]
    fn every_kind_is_made_for_a_note_that_allows_it() {
        for note in [SPIRIT, JINN] {
            let all = mutations_within(note, &game(), &ghosts());
            let kinds: Vec<Kind> = all.iter().map(|mutated| mutated.kind).collect();
            assert_eq!(kinds, [Kind::SwapName, Kind::ChangeNumber, Kind::Negate]);
            for mutated in &all {
                assert_eq!(mutated.original, note);
                assert_ne!(mutated.text, note);
            }
        }
    }

    #[test]
    fn nothing_is_made_when_nothing_safe_applies() {
        let note = "Keep the lights on so your sanity stays high.";
        assert!(mutations_within(note, &game(), &ghosts()).is_empty());
        assert!(mutations("", &game()).is_empty());
    }

    #[test]
    fn a_mutation_outside_the_note_limits_is_not_made() {
        // "can" to "cannot" would make this note 402 characters long.
        let mut long = String::from("A Banshee can hunt early");
        while long.chars().count() < 398 {
            long.push_str(" x");
        }
        long.push('.');
        assert_eq!(long.chars().count(), 399);
        assert_eq!(negated(&long), None);
        // "cannot" to "can" would make this note 24 characters long.
        let short = "A Jinn cannot hunt alone...";
        assert_eq!(short.chars().count(), 27);
        assert_eq!(negated(short), None);
    }
}
