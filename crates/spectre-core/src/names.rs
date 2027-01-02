//! The game's names and the other ways people write them.
//!
//! Players do not write names the way the wiki titles its pages: they say
//! "Tanglewood" for "6 Tanglewood Drive", "DOTS" for "D.O.T.S. Projector" and
//! "crucifixes" for "Crucifix". Comparing a note against the raw titles would
//! reject correct notes, so every name gets a set of other spellings. The safe
//! ones are worked out here from the title; the ones that need knowledge of
//! the game (short forms, old names) come from the game profile.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;

use crate::game::NameAliases;

/// Every name of one game, and the spellings that lead to each.
#[derive(Debug, Clone, Default)]
pub struct Names {
    /// The names as the wiki spells them: the titles in the order given, then
    /// the names only the game profile knows.
    all: Vec<String>,
    /// A spelling, lower case with single spaces, to its place in `all`.
    by_spelling: HashMap<String, usize>,
    /// The most words any spelling has, so `find` knows how far to look ahead.
    longest: usize,
}

/// One name found in a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The name as the wiki spells it.
    pub name: String,
    /// Where the mention starts in the text, in bytes.
    pub start: usize,
    /// Where the mention ends in the text, in bytes. A possessive ending
    /// ("the Mimic's") is left outside, so the range can be replaced with
    /// another name.
    pub end: usize,
}

/// How far a spelling is trusted. When two names claim one spelling the more
/// trusted claim wins; two equal claims cancel out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Trust {
    /// The name itself.
    Own,
    /// Written by hand in the game profile.
    Hand,
    /// Worked out from a name or a hand-written alias.
    Generated,
}

/// One word of a text or a title.
struct Word {
    /// Lower case, without the full stops of an abbreviation.
    text: String,
    start: usize,
    end: usize,
    /// Where the text after this word starts: past a possessive ending, or
    /// past the full stop that closes an abbreviation.
    after: usize,
    /// Whether the word was written with a possessive ending.
    possessive: bool,
}

impl Names {
    /// `titles`: the wiki's page titles for ghosts, items, maps (see
    /// `ingest::game_terms`). `extra`: hand-written aliases from the game
    /// profile. A profile entry whose name is not a title still counts as a
    /// name, because the profile is trusted.
    pub fn build(titles: &[String], extra: &[NameAliases]) -> Names {
        let mut all: Vec<String> = Vec::new();
        let mut own: HashMap<String, usize> = HashMap::new();
        let mut claims: HashMap<String, (Trust, Option<usize>)> = HashMap::new();

        for title in titles {
            add_name(title, &mut all, &mut own, &mut claims);
        }
        for entry in extra {
            let index = add_name(&entry.name, &mut all, &mut own, &mut claims);
            for alias in &entry.aliases {
                let words = words(alias);
                let written: Vec<String> = words.iter().map(|word| word.text.clone()).collect();
                if written.is_empty() {
                    continue;
                }
                claim(&mut claims, written.join(" "), Trust::Hand, index);
                for spelling in spellings(&words) {
                    for form in number_forms(&spelling) {
                        // A hand-written "dots" must not make every "dot" a name.
                        if form != written && !is_common_word(&form) {
                            claim(&mut claims, form.join(" "), Trust::Generated, index);
                        }
                    }
                }
            }
        }

        let by_spelling: HashMap<String, usize> = claims
            .into_iter()
            .filter_map(|(spelling, (_, index))| Some((spelling, index?)))
            .collect();
        let longest = by_spelling
            .keys()
            .map(|spelling| spelling.split(' ').count())
            .max()
            .unwrap_or(0);
        Names {
            all,
            by_spelling,
            longest,
        }
    }

    /// The wiki's spelling of a name, given any way of writing it. `None`
    /// when the words are not a name, or could be two different names.
    pub fn canonical(&self, word_or_phrase: &str) -> Option<&str> {
        let spelling: Vec<String> = words(word_or_phrase)
            .into_iter()
            .map(|word| word.text)
            .collect();
        self.by_spelling
            .get(&spelling.join(" "))
            .map(|&index| self.all[index].as_str())
    }

    /// Every name mentioned in `text`, in the order they appear. At each
    /// place the longest name wins ("Ghost Orb" over "Ghost"), only whole
    /// words count ("Oni" is not in "onion"), and no two overlap.
    pub fn find(&self, text: &str) -> Vec<Found> {
        let words = words(text);
        let mut found = Vec::new();
        let mut at = 0;
        while at < words.len() {
            let most = self.longest.min(words.len() - at);
            let hit = (1..=most).rev().find_map(|count| {
                let run = &words[at..at + count];
                let together = run
                    .windows(2)
                    .all(|pair| is_one_phrase(&text[pair[0].after..pair[1].start]));
                if !together {
                    return None;
                }
                let spelling: Vec<&str> = run.iter().map(|word| word.text.as_str()).collect();
                let index = *self.by_spelling.get(&spelling.join(" "))?;
                Some((count, index))
            });
            match hit {
                Some((count, index)) => {
                    found.push(Found {
                        name: self.all[index].clone(),
                        start: words[at].start,
                        end: words[at + count - 1].end,
                    });
                    at += count;
                }
                None => at += 1,
            }
        }
        found
    }

    /// Every name, as the wiki spells it.
    pub fn all(&self) -> &[String] {
        &self.all
    }
}

/// Adds a name and the spellings worked out from it, and says where it is in
/// `all`. A name already there (in any letter case) is not added twice; the
/// first spelling stays.
fn add_name(
    name: &str,
    all: &mut Vec<String>,
    own: &mut HashMap<String, usize>,
    claims: &mut HashMap<String, (Trust, Option<usize>)>,
) -> usize {
    let words = words(name);
    let written: Vec<String> = words.iter().map(|word| word.text.clone()).collect();
    let key = if written.is_empty() {
        // A name with no letters or digits cannot be found in a text, but it
        // is still a name.
        name.trim().to_lowercase()
    } else {
        written.join(" ")
    };
    if let Some(&index) = own.get(&key) {
        return index;
    }
    let index = all.len();
    all.push(name.to_string());
    own.insert(key, index);
    if written.is_empty() {
        return index;
    }
    claim(claims, written.join(" "), Trust::Own, index);
    for spelling in spellings(&words) {
        for shortened in shortenings(&spelling) {
            for form in number_forms(&shortened) {
                if form == written {
                    continue;
                }
                // "The Door" must not make every "door" a name.
                if form.len() < written.len() && is_common_word(&form) {
                    continue;
                }
                claim(claims, form.join(" "), Trust::Generated, index);
            }
        }
    }
    index
}

/// Records that a spelling leads to a name, unless a more trusted claim is
/// there already. Two equally trusted claims for different names leave the
/// spelling leading to neither.
fn claim(
    claims: &mut HashMap<String, (Trust, Option<usize>)>,
    spelling: String,
    trust: Trust,
    index: usize,
) {
    match claims.get_mut(&spelling) {
        None => {
            claims.insert(spelling, (trust, Some(index)));
        }
        Some(held) if trust < held.0 => *held = (trust, Some(index)),
        Some(held) if trust == held.0 && held.1 != Some(index) => held.1 = None,
        Some(_) => {}
    }
}

/// The words as written, and also with each possessive ending joined on
/// without its apostrophe ("Nell's Diner" is also written "Nells Diner").
fn spellings(words: &[Word]) -> Vec<Vec<String>> {
    let plain: Vec<String> = words.iter().map(|word| word.text.clone()).collect();
    if !words.iter().any(|word| word.possessive) {
        return vec![plain];
    }
    let joined = words
        .iter()
        .map(|word| match word.possessive {
            true => format!("{}s", word.text),
            false => word.text.clone(),
        })
        .collect();
    vec![plain, joined]
}

/// The name itself, and the name without a leading "the" or a leading house
/// number. First-word short forms are not made here: they collide, so they
/// come from the game profile.
fn shortenings(words: &[String]) -> Vec<Vec<String>> {
    let mut forms = vec![words.to_vec()];
    if words.len() > 1 {
        let first = &words[0];
        if first == "the" || first.chars().all(|c| c.is_ascii_digit()) {
            forms.push(words[1..].to_vec());
        }
    }
    forms
}

/// The words as given, and with the last word made plural and singular.
fn number_forms(words: &[String]) -> Vec<Vec<String>> {
    let mut forms = vec![words.to_vec()];
    let Some((last, before)) = words.split_last() else {
        return forms;
    };
    for changed in [plural(last), singular(last)].into_iter().flatten() {
        let mut form = before.to_vec();
        form.push(changed);
        forms.push(form);
    }
    forms
}

fn plural(word: &str) -> Option<String> {
    if !word.chars().all(char::is_alphabetic) || word.ends_with('s') {
        return None;
    }
    if ["x", "z", "ch", "sh"].iter().any(|end| word.ends_with(end)) {
        return Some(format!("{word}es"));
    }
    if let Some(stem) = word.strip_suffix('y') {
        if stem.chars().last().is_some_and(|c| !"aeiou".contains(c)) {
            return Some(format!("{stem}ies"));
        }
    }
    Some(format!("{word}s"))
}

fn singular(word: &str) -> Option<String> {
    // Short words ending in "s" are rarely plurals ("gas", "bus").
    if !word.chars().all(char::is_alphabetic) || word.chars().count() <= 3 {
        return None;
    }
    if let Some(stem) = word.strip_suffix("ies") {
        return Some(format!("{stem}y"));
    }
    for end in ["xes", "zes", "ches", "shes", "sses"] {
        if word.ends_with(end) {
            return Some(word[..word.len() - 2].to_string());
        }
    }
    if ["ss", "us", "is"].iter().any(|end| word.ends_with(end)) {
        return None;
    }
    word.strip_suffix('s').map(str::to_string)
}

/// Splits a text into words. An abbreviation with full stops ("D.O.T.S.") is
/// one word, read without them. A possessive ending is not part of the word.
fn words(text: &str) -> Vec<Word> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(r"(\p{L}(?:\.\p{L})+\b|[\p{L}\p{N}]+)(['\u{2019}]s\b)?")
            .expect("the word pattern is valid")
    });
    pattern
        .captures_iter(text)
        .map(|captures| {
            let word = captures.get(1).expect("the word group always matches");
            let whole = captures.get(0).expect("group 0 always matches");
            let abbreviation = word.as_str().contains('.');
            let mut after = whole.end();
            if abbreviation && text[after..].starts_with('.') {
                after += 1;
            }
            Word {
                text: word.as_str().replace('.', "").to_lowercase(),
                start: word.start(),
                end: word.end(),
                after,
                possessive: captures.get(2).is_some(),
            }
        })
        .collect()
}

/// Whether what stands between two words lets them be one name: spaces, line
/// breaks or a hyphen, but no comma or full stop. "I saw a ghost. Orbs were
/// there too" does not mention a Ghost Orb.
fn is_one_phrase(between: &str) -> bool {
    between.chars().all(|c| c.is_whitespace() || c == '-')
}

/// Whether the words are a single everyday English word, which is too easily
/// written without meaning the game's name.
fn is_common_word(words: &[String]) -> bool {
    static COMMON: OnceLock<HashSet<&'static str>> = OnceLock::new();
    let [word] = words else {
        return false;
    };
    COMMON
        .get_or_init(|| COMMON_WORDS.split_whitespace().collect())
        .contains(word.as_str())
}

/// Everyday words a shortened title could come down to. Not a dictionary:
/// the little words of English, and the plain nouns, verbs and adjectives
/// that game titles are made of.
const COMMON_WORDS: &str = "
    a about above after again all also an and any are around as at away back be because been
    before being below between both but by can could did do does down during each few for from
    had has have he her here him his how i if in into is it its just like many may me more most
    much must my near no not now of off on once one only or other our out over own same she
    should so some such than that the their them then there these they this those through to
    too under until up us very was we were what when where which while who why will with
    would you your
    two three four five six seven eight nine ten first second third last next
    activity air alarm area attack bag ball bar basement bath bathroom bed bedroom bell big
    black blood blue board body bone bones book books bottle box boxes boy breaker bridge
    building burn bus call camera camp candle car card cards case cell chair chance child
    children church city class clock close cold contract corner court cross cup dark day dead
    death difficulty dog doll door doors dot down drive drop end entrance event evidence exit
    eye eyes face fall farm fast field fire floor food foot fuse game garage garden gate ghost
    ghosts girl glass gold green ground group guide gun hall hallway hand head heart heat
    high hill home hope hospital house hunt hunting ice item items job journal keep key keys
    kid kids kill kitchen knife lake lamp level life light lights line list live lock long
    look low main man map maps match medium men meter mirror money monkey moon music name new
    night noise note number office old open orb paper park part paw people person phone photo
    picture place plan play player players point power prison push radio rain read red rest
    ring road rock room rooms run safe salt school sea sense set shop short show shut sign
    sink site sleep slow small smoke snow sound speed spot stage stairs star start step stick
    stone stop store street sun switch table talk team temperature test thing time tool tools
    top town tree truck turn twin van video voice walk wall war watch water way white wind
    window woman wood word work world writing year yellow young
";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::GameProfile;

    const PROFILE: &str = include_str!("../../../games/phasmophobia.toml");

    fn titles(list: &[&str]) -> Vec<String> {
        list.iter().map(|title| title.to_string()).collect()
    }

    fn alias(name: &str, aliases: &[&str]) -> NameAliases {
        NameAliases {
            name: name.into(),
            aliases: titles(aliases),
        }
    }

    /// The names a real knowledge base has, with the built-in profile's
    /// hand-written aliases.
    fn game() -> Names {
        let profile = GameProfile::parse(PROFILE).unwrap();
        Names::build(
            &titles(&[
                "6 Tanglewood Drive",
                "10 Ridgeview Court",
                "42 Edgefield Road",
                "Bleasdale Farmhouse",
                "Grafton Farmhouse",
                "Sunny Meadows Mental Institution",
                "D.O.T.S. Projector",
                "Crucifix",
                "Incense",
                "EMF Reader",
                "Parabolic Microphone",
                "Ultraviolet",
                "Spirit Box",
                "Ghost",
                "Ghost Orb",
                "Tarot Cards",
                "Banshee",
                "Demon",
                "Jinn",
                "Oni",
                "Spirit",
                "The Mimic",
                "The Twins",
            ]),
            &profile.names,
        )
    }

    fn found(names: &Names, text: &str) -> Vec<(String, String)> {
        names
            .find(text)
            .into_iter()
            .map(|hit| (hit.name, text[hit.start..hit.end].to_string()))
            .collect()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(name, written)| (name.to_string(), written.to_string()))
            .collect()
    }

    #[test]
    fn a_name_is_matched_in_any_letter_case() {
        let names = game();
        assert_eq!(names.canonical("banshee"), Some("Banshee"));
        assert_eq!(names.canonical("SPIRIT BOX"), Some("Spirit Box"));
        assert_eq!(names.canonical("  ghost   orb "), Some("Ghost Orb"));
    }

    #[test]
    fn plurals_singulars_and_possessives_lead_to_the_name() {
        let names = game();
        assert_eq!(names.canonical("Crucifixes"), Some("Crucifix"));
        assert_eq!(names.canonical("ghost orbs"), Some("Ghost Orb"));
        assert_eq!(names.canonical("Banshees"), Some("Banshee"));
        assert_eq!(names.canonical("Tarot Card"), Some("Tarot Cards"));
        assert_eq!(names.canonical("the Banshee's"), None);
        assert_eq!(names.canonical("Banshee's"), Some("Banshee"));
        assert_eq!(names.canonical("Banshee\u{2019}s"), Some("Banshee"));
    }

    #[test]
    fn a_plural_ending_in_ies_leads_to_the_name() {
        let names = Names::build(&titles(&["Music Box", "Teddy"]), &[]);
        assert_eq!(names.canonical("teddies"), Some("Teddy"));
        assert_eq!(names.canonical("music boxes"), Some("Music Box"));
    }

    #[test]
    fn a_leading_the_may_be_left_out() {
        let names = game();
        assert_eq!(names.canonical("Mimic"), Some("The Mimic"));
        assert_eq!(names.canonical("the mimic"), Some("The Mimic"));
        assert_eq!(names.canonical("Twins"), Some("The Twins"));
        assert_eq!(names.canonical("mimics"), Some("The Mimic"));
    }

    #[test]
    fn a_leading_house_number_may_be_left_out() {
        let names = game();
        assert_eq!(
            names.canonical("Tanglewood Drive"),
            Some("6 Tanglewood Drive")
        );
        assert_eq!(
            names.canonical("ridgeview court"),
            Some("10 Ridgeview Court")
        );
    }

    #[test]
    fn punctuation_in_a_name_may_be_left_out() {
        let names = game();
        assert_eq!(
            names.canonical("DOTS Projector"),
            Some("D.O.T.S. Projector")
        );
        assert_eq!(
            names.canonical("d.o.t.s. projectors"),
            Some("D.O.T.S. Projector")
        );
        assert_eq!(names.canonical("spirit-box"), Some("Spirit Box"));
        let diner = Names::build(&titles(&["Nell's Diner"]), &[]);
        assert_eq!(diner.canonical("Nells Diner"), Some("Nell's Diner"));
        assert_eq!(diner.canonical("nell's diner"), Some("Nell's Diner"));
    }

    #[test]
    fn the_first_word_alone_is_not_a_name_without_the_profile() {
        let names = Names::build(&titles(&["6 Tanglewood Drive", "Bleasdale Farmhouse"]), &[]);
        assert_eq!(names.canonical("Tanglewood"), None);
        assert_eq!(names.canonical("Bleasdale"), None);
    }

    #[test]
    fn the_profile_adds_the_short_and_old_names() {
        let names = game();
        for (written, name) in [
            ("Tanglewood", "6 Tanglewood Drive"),
            ("Sunny Meadows", "Sunny Meadows Mental Institution"),
            ("DOTS", "D.O.T.S. Projector"),
            ("D.O.T.S.", "D.O.T.S. Projector"),
            ("d.o.t.s", "D.O.T.S. Projector"),
            ("Smudge Sticks", "Incense"),
            ("smudge stick", "Incense"),
            ("smudge", "Incense"),
            ("Bleasdale", "Bleasdale Farmhouse"),
            ("Grafton", "Grafton Farmhouse"),
            ("Ridgeview", "10 Ridgeview Court"),
            ("Edgefield", "42 Edgefield Road"),
            ("parabolic", "Parabolic Microphone"),
            ("para mic", "Parabolic Microphone"),
            ("para mics", "Parabolic Microphone"),
            ("EMF", "EMF Reader"),
            ("UV", "Ultraviolet"),
            ("uv lights", "Ultraviolet"),
        ] {
            assert_eq!(names.canonical(written), Some(name), "{written}");
        }
    }

    #[test]
    fn a_hand_written_alias_does_not_make_a_common_word_a_name() {
        let names = game();
        assert_eq!(names.canonical("dot"), None);
        assert!(names.find("There is a dot on the wall.").is_empty());
    }

    #[test]
    fn a_profile_name_that_is_not_a_title_is_still_a_name() {
        let names = Names::build(
            &titles(&["Banshee"]),
            &[alias("Incense", &["smudge sticks"])],
        );
        assert_eq!(names.all(), ["Banshee", "Incense"]);
        assert_eq!(names.canonical("incense"), Some("Incense"));
        assert_eq!(names.canonical("Smudge Sticks"), Some("Incense"));
    }

    #[test]
    fn a_profile_name_takes_the_spelling_of_its_title() {
        let names = Names::build(&titles(&["EMF Reader"]), &[alias("Emf reader", &["emf"])]);
        assert_eq!(names.all(), ["EMF Reader"]);
        assert_eq!(names.canonical("emf"), Some("EMF Reader"));
    }

    #[test]
    fn an_alias_of_two_names_leads_to_neither() {
        let names = Names::build(
            &titles(&["Bleasdale Farmhouse", "Grafton Farmhouse"]),
            &[
                alias("Bleasdale Farmhouse", &["the farm house", "bleasdale"]),
                alias("Grafton Farmhouse", &["the farm house"]),
            ],
        );
        assert_eq!(names.canonical("the farm house"), None);
        assert!(names.find("We played the farm house twice.").is_empty());
        assert_eq!(names.canonical("bleasdale"), Some("Bleasdale Farmhouse"));
    }

    #[test]
    fn two_generated_aliases_that_collide_lead_to_neither() {
        let names = Names::build(&titles(&["The Mimic", "6 Mimic"]), &[]);
        assert_eq!(names.canonical("mimic"), None);
        assert_eq!(names.canonical("the mimic"), Some("The Mimic"));
        assert_eq!(names.canonical("6 mimic"), Some("6 Mimic"));
    }

    #[test]
    fn a_name_keeps_its_own_spelling_when_an_alias_claims_it() {
        let names = Names::build(
            &titles(&["Spirit", "Spirits", "UV Light", "Ultraviolet"]),
            &[alias("Ultraviolet", &["uv light"])],
        );
        assert_eq!(names.canonical("Spirits"), Some("Spirits"));
        assert_eq!(names.canonical("Spirit"), Some("Spirit"));
        assert_eq!(names.canonical("uv light"), Some("UV Light"));
    }

    #[test]
    fn a_common_word_is_not_an_alias_of_a_longer_title() {
        let names = Names::build(&titles(&["The Door", "The Mimic", "6 Road", "Hunt"]), &[]);
        assert_eq!(names.canonical("door"), None);
        assert_eq!(names.canonical("doors"), None);
        assert_eq!(names.canonical("road"), None);
        assert_eq!(names.canonical("the door"), Some("The Door"));
        assert_eq!(names.canonical("the doors"), Some("The Door"));
        assert_eq!(names.canonical("mimic"), Some("The Mimic"));
        // A title that is itself a common word is still a name.
        assert_eq!(names.canonical("hunt"), Some("Hunt"));
        assert_eq!(names.canonical("hunts"), Some("Hunt"));
    }

    #[test]
    fn find_matches_whole_words_only() {
        let names = game();
        assert!(names
            .find("A Demonic onion is not a ghostly thing.")
            .is_empty());
        assert_eq!(
            found(&names, "An Oni, not a Demon."),
            pairs(&[("Oni", "Oni"), ("Demon", "Demon")])
        );
    }

    #[test]
    fn find_prefers_the_longest_name() {
        let names = game();
        assert_eq!(
            found(&names, "The ghost left Ghost Orbs near the spirit box."),
            pairs(&[
                ("Ghost", "ghost"),
                ("Ghost Orb", "Ghost Orbs"),
                ("Spirit Box", "spirit box"),
            ])
        );
    }

    #[test]
    fn find_gives_byte_ranges_into_the_original_text() {
        let names = game();
        let text = "Caf\u{e9} na\u{ef}ve: the Mimic\u{2019}s orbs, then D.O.T.S. in Tanglewood.";
        let hits = names.find(text);
        let written: Vec<&str> = hits.iter().map(|hit| &text[hit.start..hit.end]).collect();
        assert_eq!(written, ["the Mimic", "D.O.T.S", "Tanglewood"]);
        let named: Vec<&str> = hits.iter().map(|hit| hit.name.as_str()).collect();
        assert_eq!(
            named,
            ["The Mimic", "D.O.T.S. Projector", "6 Tanglewood Drive"]
        );
    }

    #[test]
    fn find_never_overlaps() {
        let names = Names::build(&titles(&["Spirit", "Spirit Box", "Box Fan"]), &[]);
        let text = "spirit box fan";
        let hits = names.find(text);
        assert_eq!(found(&names, text), pairs(&[("Spirit Box", "spirit box")]));
        assert!(hits.windows(2).all(|pair| pair[0].end <= pair[1].start));
    }

    #[test]
    fn find_does_not_join_words_across_a_sentence_or_a_comma() {
        let names = game();
        assert_eq!(
            found(
                &names,
                "It was a ghost. Orbs came later, and a spirit, box in hand."
            ),
            pairs(&[("Ghost", "ghost"), ("Spirit", "spirit")])
        );
        assert_eq!(
            found(&names, "the D.O.T.S. Projector and a ghost\norb"),
            pairs(&[
                ("D.O.T.S. Projector", "D.O.T.S. Projector"),
                ("Ghost Orb", "ghost\norb"),
            ])
        );
    }

    #[test]
    fn find_reads_the_names_players_write() {
        let names = game();
        let text = "On Sunny Meadows we lit smudge sticks, placed crucifixes and \
                    watched the DOTS while the twins hunted.";
        assert_eq!(
            found(&names, text),
            pairs(&[
                ("Sunny Meadows Mental Institution", "Sunny Meadows"),
                ("Incense", "smudge sticks"),
                ("Crucifix", "crucifixes"),
                ("D.O.T.S. Projector", "DOTS"),
                ("The Twins", "the twins"),
            ])
        );
    }

    #[test]
    fn no_names_find_nothing() {
        let names = Names::build(&[], &[]);
        assert!(names.all().is_empty());
        assert!(names.find("A Banshee screamed.").is_empty());
        assert_eq!(names.canonical(""), None);
    }

    #[test]
    fn the_built_in_profile_lists_its_aliases() {
        let profile = GameProfile::parse(PROFILE).unwrap();
        let incense = profile
            .names
            .iter()
            .find(|entry| entry.name == "Incense")
            .unwrap();
        assert!(incense.aliases.contains(&"smudge sticks".to_string()));
        // Every hand-written alias leads to its own name when nothing else
        // claims it.
        let names = Names::build(&[], &profile.names);
        for entry in &profile.names {
            for written in &entry.aliases {
                assert_eq!(names.canonical(written), Some(entry.name.as_str()));
            }
        }
    }
}
