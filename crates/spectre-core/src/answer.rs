//! The question pipeline: retrieve, build a grounded prompt, stream the
//! model's answer, and report which sources it cited.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use anyhow::{bail, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::game::GameProfile;
use crate::kb::KnowledgeBase;
use crate::ollama::{ChatMessage, Ollama};
use crate::progress::{self, Progress};
use crate::settings::Settings;
use crate::telemetry;
use crate::trace::{self, Heard, Passage, Trace};

/// One numbered source shown to the model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnswerSource {
    /// The number the model cites it by.
    pub index: usize,
    pub title: String,
    pub section: String,
    pub uri: String,
    pub kind: String,
    pub authority: String,
    pub game_version: Option<String>,
    pub published_at: Option<String>,
    pub retrieved_at: String,
    /// Whether the answer cites this source.
    pub cited: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Answer {
    pub text: String,
    /// Every source the model was given, in citation order.
    pub sources: Vec<AnswerSource>,
}

/// What the prompt has the model say when the sources hold no answer. The
/// player never sees it: it is swapped for `NO_SOURCE_REPLY`.
const NO_SOURCE: &str = "I don't have a source for that.";

/// What the player is shown instead.
const NO_SOURCE_REPLY: &str =
    "I don't have a source for that one, so I won't guess. Try asking it another way, or add a source that covers it.";

/// Small models sometimes start the closing "Next:" line and then stop,
/// having nothing to put on it. A label with nothing after it is dropped.
fn without_dangling_next(text: &str) -> &str {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let dangling =
        PATTERN.get_or_init(|| Regex::new(r"(?i)\s*\**next:?\**:?\s*$").expect("valid pattern"));
    match dangling.find(text) {
        Some(found) => text[..found.start()].trim_end(),
        None => text,
    }
}

/// Whether text streamed so far could still turn out to be the no-source
/// reply, in which case it is held back instead of shown.
fn may_be_no_source(text: &str) -> bool {
    let text = text.trim_start();
    NO_SOURCE.starts_with(text) || text.starts_with(NO_SOURCE)
}

struct Turn {
    question: String,
    answer: String,
}

pub struct Answerer {
    pub kb: KnowledgeBase,
    pub profile: GameProfile,
    ollama: Ollama,
    chat_model: String,
    top_k: usize,
    game_version: String,
    /// The conversation so far, oldest first.
    history: Mutex<VecDeque<Turn>>,
    /// How many exchanges are remembered, so a follow-up such as "and how
    /// fast is it?" makes sense. The overlay shows exactly these.
    remembered_turns: usize,
    trace_enabled: bool,
    /// What the player has got done so far this investigation.
    progress: Mutex<Progress>,
    /// Whether progress is written to disk for the next session.
    keep_progress: bool,
}

/// Tidies the model's rewritten search. Anything that does not look like
/// one (empty, or long enough to be an answer) is refused.
fn usable_search(reply: &str) -> Option<String> {
    let line = reply.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line
        .trim_start_matches("Search:")
        .trim()
        .trim_matches(['"', '\'', '`', '*'])
        .trim();
    let words = line.split_whitespace().count();
    (2..=30).contains(&words).then(|| line.to_string())
}

impl Answerer {
    pub fn new(settings: &Settings, profile: GameProfile) -> Result<Self> {
        let ollama = Ollama::new(&settings.ollama_url)?;
        let profile_id = profile.id.clone();
        if settings.trace_enabled {
            // Tidying old traces is not worth failing to start over.
            let _ = trace::prune(settings.trace_days);
        }
        let kb = KnowledgeBase::open(&profile.id, ollama.clone(), &settings.embedding_model)?;
        Ok(Self {
            kb,
            profile,
            ollama,
            chat_model: settings.chat_model.clone(),
            top_k: settings.top_k.max(1),
            game_version: settings.game_version.clone(),
            history: Mutex::new(VecDeque::new()),
            remembered_turns: settings.max_messages.max(1),
            trace_enabled: settings.trace_enabled,
            progress: Mutex::new(Progress::load(&profile_id)),
            keep_progress: true,
        })
    }

    /// Takes over the conversation memory of the answerer this one replaces.
    pub fn continuing(self, earlier: &Answerer) -> Self {
        let noted = earlier
            .progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        *self
            .progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = noted;
        self
    }

    /// For trying questions out away from the game: starts with nothing
    /// noted and writes nothing down, so a test never ends up in what the
    /// player's own coach remembers.
    pub fn without_saved_progress(mut self) -> Self {
        self.progress = Mutex::new(Progress::default());
        self.keep_progress = false;
        self
    }

    fn history(&self) -> std::sync::MutexGuard<'_, VecDeque<Turn>> {
        self.history
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn remember(&self, question: &str, answer: &str) {
        let mut history = self.history();
        history.push_back(Turn {
            question: question.to_string(),
            answer: answer.to_string(),
        });
        while history.len() > self.remembered_turns {
            history.pop_front();
        }
    }

    pub fn ollama(&self) -> &Ollama {
        &self.ollama
    }

    /// Earlier exchanges, for the model. Their citation numbers are left
    /// out: they point at the sources of those turns, which are not the
    /// sources given now, and a model shown them argues with itself about
    /// passages it can no longer see.
    fn earlier_turns(&self) -> Vec<ChatMessage> {
        self.history()
            .iter()
            .flat_map(|turn| {
                [
                    ChatMessage::user(turn.question.as_str()),
                    ChatMessage::assistant(without_citations(&turn.answer)),
                ]
            })
            .collect()
    }

    /// Turns what the player said into something to search for.
    ///
    /// Players talk, they do not type searches: "it's definitely the
    /// favourite room, so what's going on?" names nothing to look up, and a
    /// long spoken ramble matches whichever passages share its filler words.
    /// The model, which has the conversation, writes the search instead.
    /// `None` when it fails, and the player's own words are used alone.
    async fn rewritten_search(&self, question: &str) -> Option<String> {
        let mut said = String::new();
        for turn in self.history().iter().rev().take(2).rev() {
            said.push_str(&format!(
                "Player: {}\nCoach: {}\n",
                turn.question, turn.answer
            ));
        }
        said.push_str(&format!("Player: {question}"));
        let instructions = format!(
            "You write searches for a {game} wiki. Read the conversation and write one search, \
             15 words at most, for the wiki passages that would best answer the player's LAST \
             message. If the last message is a complete question by itself, search for exactly \
             what it asks and ignore the earlier messages. Otherwise use the earlier messages \
             only to work out what it refers to, and name that thing in the game's own terms. \
             Leave out whatever the player says is already done. Reply with the search and \
             nothing else.",
            game = self.profile.name,
        );
        let messages = [ChatMessage::system(instructions), ChatMessage::user(said)];
        let reply = self
            .ollama
            .chat_stream(&self.chat_model, &messages, |_| {})
            .await
            .ok()?;
        usable_search(&reply.text)
    }

    /// The passages to answer from: the best matches for the player's own
    /// words and for the rewritten search, in equal measure, so neither a
    /// rambling question nor a poor rewrite can lose the answer.
    async fn context(
        &self,
        question: &str,
        rewritten: Option<&str>,
    ) -> Result<Vec<(AnswerSource, String, f32, &'static str)>> {
        let pinned = Some(self.game_version.as_str()).filter(|version| !version.is_empty());
        let own = self.kb.search(question, self.top_k, pinned).await?;
        let found = match rewritten {
            Some(rewritten) => self.kb.search(rewritten, self.top_k, pinned).await?,
            None => Vec::new(),
        };
        // Taken turn about, the player's own words first: a question that
        // already says what it means keeps its best matches at the top.
        let mut own = own.into_iter().map(|hit| (hit, "question"));
        let mut found = found.into_iter().map(|hit| (hit, "rewritten"));
        let mut hits: Vec<(crate::kb::Hit, &'static str)> = Vec::new();
        loop {
            let (a, b) = (own.next(), found.next());
            if a.is_none() && b.is_none() {
                break;
            }
            for (hit, found_by) in [a, b].into_iter().flatten() {
                if hits.len() < self.top_k
                    && !hits.iter().any(|(kept, _)| kept.chunk_id == hit.chunk_id)
                {
                    hits.push((hit, found_by));
                }
            }
        }
        Ok(hits
            .into_iter()
            .enumerate()
            .map(|(position, (hit, found_by))| {
                let source = AnswerSource {
                    index: position + 1,
                    title: hit.source.title,
                    section: hit.section,
                    uri: hit.source.uri,
                    kind: hit.source.kind,
                    authority: hit.source.authority,
                    game_version: hit.source.game_version,
                    published_at: hit.source.published_at,
                    retrieved_at: hit.source.retrieved_at,
                    cited: false,
                };
                (source, hit.text, hit.score, found_by)
            })
            .collect())
    }

    fn system_prompt(&self) -> String {
        system_prompt_for(&self.profile.name, &self.game_version)
    }

    /// Answers a question. Text for the screen streams through `on_token`
    /// as it arrives. `heard` says how a spoken question was captured.
    ///
    /// Every question leaves a trace of how it was handled, unless traces
    /// are switched off (see [`trace`]). When the player has agreed to
    /// sharing, the same trace is handed to [`telemetry`], whether or not
    /// a copy is kept here.
    pub async fn answer(
        &self,
        question: &str,
        heard: Option<Heard>,
        on_token: impl FnMut(&str),
    ) -> Result<Answer> {
        let started = std::time::Instant::now();
        let mut record = Trace::start(&self.profile.id, question, heard);
        let result = self.answer_traced(question, &mut record, on_token).await;
        record.total_ms = started.elapsed().as_millis() as u64;
        match &result {
            Ok(answer) => record.answer = Some(answer.text.clone()),
            Err(err) => record.error = Some(format!("{err:#}")),
        }
        if self.trace_enabled {
            // A trace that cannot be written must not cost the player their answer.
            let _ = trace::write(&record);
        }
        telemetry::trace(&record, || self.kb.store.version().ok());
        result
    }

    /// Recaps, shortlists and acknowledgements are answered from what has
    /// been noted, without the model: a shortlist has to be complete and
    /// exact, and a lookup is both of those where generated text is neither.
    /// It is also instant.
    async fn answer_traced(
        &self,
        question: &str,
        record: &mut Trace,
        mut on_token: impl FnMut(&str),
    ) -> Result<Answer> {
        if let Some(identification) = &self.profile.identification {
            let brief = {
                let mut noted = self
                    .progress
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                record.progress_before = Some(noted.clone());
                let brief =
                    progress::respond(&self.kb.store, identification, question, &mut noted)?;
                if self.keep_progress {
                    // Losing the notes to a full disk is not worth failing the answer for.
                    let _ = noted.save(&self.profile.id);
                }
                record.progress_after = Some(noted.clone());
                brief
            };
            if let Some(brief) = brief {
                record.route = brief.route.to_string();
                on_token(&brief.lead);
                self.remember(question, &brief.lead);
                let sources = brief
                    .source
                    .map(|source| AnswerSource {
                        index: 1,
                        title: source.title,
                        section: String::new(),
                        uri: source.uri,
                        kind: "lookup".into(),
                        authority: "wiki".into(),
                        game_version: None,
                        published_at: None,
                        retrieved_at: source.retrieved_at,
                        cited: true,
                    })
                    .into_iter()
                    .collect();
                return Ok(Answer {
                    text: brief.lead,
                    sources,
                });
            }
        }

        record.route = "model".to_string();
        let rewriting = std::time::Instant::now();
        let rewritten = self.rewritten_search(question).await;
        record.rewrite_ms = rewriting.elapsed().as_millis() as u64;
        record.search_query = rewritten.clone();
        let context = self.context(question, rewritten.as_deref()).await?;
        record.passages = context
            .iter()
            .map(|(source, text, score, found_by)| Passage {
                index: source.index,
                title: source.title.clone(),
                section: source.section.clone(),
                authority: source.authority.clone(),
                score: *score,
                uri: source.uri.clone(),
                chars: text.chars().count(),
                found_by: found_by.to_string(),
            })
            .collect();
        if context.is_empty() {
            bail!(
                "The {} knowledge base is empty. Open SPECTRE settings and sync the default \
                 sources, or run `spectre-kb sync`.",
                self.profile.name
            );
        }
        let mut user = String::from("Sources:\n");
        for (source, text, _, _) in &context {
            user.push_str(&format!(
                "\n[{}] {}\n{}\n",
                source.index,
                source_label(source),
                text
            ));
        }
        if let Some(identification) = &self.profile.identification {
            let noted = self
                .progress
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            // What was noted in an earlier session is not passed on until the
            // player has said it still stands: it may be another ghost's.
            let so_far = if noted.unconfirmed {
                None
            } else {
                progress::summary(&self.kb.store, identification, &noted)?
            };
            if let Some(so_far) = so_far {
                user.push_str(&format!(
                    "\nThis investigation so far (from the player's own reports; reliable, needs no citation; mention it only if the question is about which ghost it is): {so_far}\n"
                ));
            }
        }
        user.push_str(&format!("\nQuestion: {question}"));

        let mut messages = vec![ChatMessage::system(self.system_prompt())];
        messages.extend(self.earlier_turns());
        messages.push(ChatMessage::user(user));
        // Nothing is shown until the reply can no longer be the no-source
        // sentence, which the player should never see.
        record.model = Some(self.chat_model.clone());
        record.prompt = messages.clone();
        let mut held = String::new();
        let mut showing = false;
        let reply = self
            .ollama
            .chat_stream(&self.chat_model, &messages, |delta| {
                let shown = if showing {
                    delta
                } else {
                    held.push_str(delta);
                    if may_be_no_source(&held) {
                        return;
                    }
                    showing = true;
                    held.as_str()
                };
                on_token(shown);
            })
            .await?;
        record.raw_reply = Some(reply.text.clone());
        record.stats = Some(reply.stats);
        let facts = without_dangling_next(reply.text.trim());
        if facts.len() < reply.text.trim().len() {
            record
                .cleanup
                .push("dropped a closing \"Next:\" with nothing after it".to_string());
        }

        let text = if facts.is_empty() || may_be_no_source(facts) {
            record
                .cleanup
                .push("the model had no source; its stock sentence was replaced".to_string());
            on_token(NO_SOURCE_REPLY);
            NO_SOURCE_REPLY.to_string()
        } else {
            facts.to_string()
        };
        self.remember(question, &text);
        let cited = cited_indices(&text);
        let sources = context
            .into_iter()
            .map(|(mut source, _, _, _)| {
                source.cited = cited.contains(&source.index);
                source
            })
            .collect();
        Ok(Answer { text, sources })
    }
}

/// The system prompt for a game, and for a game version when the player
/// has pinned one.
fn system_prompt_for(game: &str, game_version: &str) -> String {
    let mut prompt = format!(
"You are SPECTRE, the player's coach for the game {game}, shown in an overlay while \
             they play, in an ongoing conversation with them. Earlier turns are context for what \
             the player is doing and means now.\n\n\
             When the player follows up, answers you back or adds something new, build on \
             it: never give the same answer twice. If they tell you your last suggestion is \
             done or did not help, move on to a different one from the sources, or say plainly \
             that the sources have nothing more.\n\n\
             Your job is to coach, not to recite. They are mid-game and only glance at you, \
             so say as little as possible:\n\
             - Answer what they asked in the first words. One word or one short sentence is \
             the ideal answer. Never more than two short sentences, 40 words in all.\n\
             - Give the one thing to do, not every option. Use a list only when they ask for \
             steps or options, three items at most, a few words each. Use a table only when \
             they ask to compare things.\n\
             - Leave out background, warnings they did not ask about, notes, and anything \
             that does not change what they do next. Do not repeat their question back or \
             recap what they already told you.\n\
             - If there is an obvious next step, make it the answer; do not add a separate \
             closing line.\n\
             Advice must make sense for someone trying to survive and identify the ghost: never \
             tell them to do something the sources describe as dangerous.\n\
             Be friendly, the way a patient friend who knows the game well would be: plain \
             words, contractions, speaking to \"you\". Never tease, mock or sound impatient, \
             and no slang. No greeting, no sign-off, no offer of more help.\n\n\
             Formatting: Markdown, which the overlay renders. Key terms in **bold**. No \
             headings.\n\n\
             Answer only from the numbered sources in the player's latest message. After each \
             claim, cite the source it came from by its number in square brackets, like [2]. \
             Copy numbers and names exactly as the sources give them.\n\
             Your advice must be built from the sources: turn what they say into what the \
             player should do, but add no fact, number, item or tactic they do not contain. No \
             general knowledge and no guesses. If the sources do not answer the question, or the player is not asking about \
             the game at all, reply with exactly \"{NO_SOURCE}\" and nothing else.\n\
             Each source is labelled official (the developer), wiki, community (player testing \
             and theories) or user (the player's own notes), and may carry a game version. When \
             sources disagree, say that they disagree, and prefer official over wiki over \
             community, and newer game versions over older ones. Present a claim found only in \
             community sources as a community finding, not as established fact.\n\
             The player's words were transcribed from speech and may contain misheard words; \
             read them using {game}'s vocabulary.",
            game = game,
        );
    if !game_version.is_empty() {
        prompt.push_str(&format!(
            "\nThe player is on game version {}. Ignore changes made in later versions.",
            game_version
        ));
    }
    prompt
}

/// Names the wording of the system prompt: the first 12 hex digits of the
/// SHA-256 of the prompt with the game's name left as a placeholder. Two
/// answers with the same value were written under the same instructions,
/// whatever the game.
pub fn prompt_version() -> String {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            Sha256::digest(system_prompt_for("{game}", "").as_bytes())
                .iter()
                .take(6)
                .map(|byte| format!("{byte:02x}"))
                .collect()
        })
        .clone()
}

/// The heading the model sees above a source's text.
fn source_label(source: &AnswerSource) -> String {
    let mut label = source.title.clone();
    if !source.section.is_empty() && source.section != source.title {
        label.push_str(&format!(" - {}", source.section));
    }
    let mut details = vec![source.authority.clone()];
    if let Some(version) = &source.game_version {
        details.push(format!("game version {version}"));
    }
    if let Some(date) = source
        .published_at
        .as_deref()
        .and_then(|date| date.get(..10))
    {
        let verb = if source.kind == "wiki" {
            "last edited"
        } else {
            "published"
        };
        details.push(format!("{verb} {date}"));
    }
    format!("{label} ({})", details.join("; "))
}

/// Source numbers cited in an answer, from markers like `[2]` or `[1, 3]`.
fn without_citations(text: &str) -> String {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let citation =
        PATTERN.get_or_init(|| Regex::new(r" ?\[\d+(?:\s*[,;]\s*\d+)*\]").expect("valid pattern"));
    citation.replace_all(text, "").into_owned()
}

fn cited_indices(text: &str) -> Vec<usize> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern =
        PATTERN.get_or_init(|| Regex::new(r"\[(\d+(?:\s*[,;]\s*\d+)*)\]").expect("valid pattern"));
    let mut indices = Vec::new();
    for captures in pattern.captures_iter(text) {
        for number in captures[1].split([',', ';']) {
            if let Ok(index) = number.trim().parse::<usize>() {
                if !indices.contains(&index) {
                    indices.push(index);
                }
            }
        }
    }
    indices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_version_names_the_wording_and_not_the_game() {
        let version = prompt_version();
        assert_eq!(version.len(), 12);
        assert!(version.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(version, prompt_version());
        assert!(system_prompt_for("Phasmophobia", "").contains("for the game Phasmophobia"));
        assert!(system_prompt_for("Phasmophobia", "0.9").contains("game version 0.9"));
    }

    #[test]
    fn finds_citation_markers() {
        assert_eq!(
            cited_indices("Fast [2]. Slow near players [1, 3]. Also [2]."),
            vec![2, 1, 3]
        );
        assert!(cited_indices(NO_SOURCE_REPLY).is_empty());
    }

    #[test]
    fn earlier_answers_lose_their_citation_numbers() {
        assert_eq!(
            without_citations("It could be a **Shade** [1][4]. Leave the room [2, 3]."),
            "It could be a **Shade**. Leave the room."
        );
    }

    #[test]
    fn drops_a_next_line_with_nothing_on_it() {
        assert_eq!(
            without_dangling_next("Watch what it does. Next:"),
            "Watch what it does."
        );
        assert_eq!(
            without_dangling_next("Watch what it does.\n\n**Next:**"),
            "Watch what it does."
        );
        assert_eq!(
            without_dangling_next("Hide.\n**Next:** grab the salt."),
            "Hide.\n**Next:** grab the salt."
        );
        assert_eq!(without_dangling_next("Next:"), "");
    }

    #[test]
    fn holds_back_only_the_no_source_reply() {
        assert!(may_be_no_source(""));
        assert!(may_be_no_source("I don't have"));
        assert!(may_be_no_source(" I don't have a source for that.\n"));
        assert!(may_be_no_source("I don't have a source for that. [2]"));
        assert!(!may_be_no_source(
            "I don't have to tell you the Demon hunts at 70% [2]."
        ));
        assert!(!may_be_no_source("The Demon"));
    }

    #[test]
    fn accepts_only_replies_that_look_like_a_search() {
        assert_eq!(
            usable_search("\"identifying ghosts by behaviour, low activity\"\n").as_deref(),
            Some("identifying ghosts by behaviour, low activity")
        );
        assert_eq!(
            usable_search("Search: Shade ghost behaviour").as_deref(),
            Some("Shade ghost behaviour")
        );
        assert_eq!(usable_search(""), None);
        assert_eq!(usable_search("Okay"), None);
        let answer = "The ghost may be shy. ".repeat(10);
        assert_eq!(usable_search(&answer), None);
    }

    #[test]
    fn labels_carry_authority_version_and_date() {
        let source = AnswerSource {
            index: 1,
            title: "0.9.0.1".into(),
            section: "Fixes".into(),
            uri: "u".into(),
            kind: "wiki".into(),
            authority: "wiki".into(),
            game_version: Some("0.9.0.1".into()),
            published_at: Some("2026-12-05T12:15:37Z".into()),
            retrieved_at: "now".into(),
            cited: false,
        };
        assert_eq!(
            source_label(&source),
            "0.9.0.1 - Fixes (wiki; game version 0.9.0.1; last edited 2026-12-05)"
        );
    }
}
