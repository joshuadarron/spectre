//! Notes on the command line: taking them, checking them, and looking at
//! what the pipeline wrote down.
//!
//! Notes are only stored when Claude wrote them and the wiki check let them
//! through. Everything else is kept out of the knowledge base and written to
//! the ledger with the reason, so a person can read what was held and why.
//! The parts that decide what is said (the summary, the reports, the
//! arithmetic of the check's test) are plain functions with tests; the parts
//! that call a model or open a file are thin.

use std::future::Future;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use spectre_core::game::GameProfile;
use spectre_core::ingest::check::{self, Judged, State, NOT_ASKED};
use spectre_core::ingest::distil::{self, Held};
use spectre_core::ingest::mutate::{self, Kind};
use spectre_core::ingest::{self, mediawiki, youtube, AddOptions};
use spectre_core::kb::{Document, Ingested, KnowledgeBase, Section};
use spectre_core::ledger::{Decision, Ledger, Limits, Report, Row};
use spectre_core::names::Names;
use spectre_core::ollama::{ChatMessage, Ollama};
use spectre_core::paths;

use crate::claude::{self, Writer};

/// Added to the reason of a note the wiki was silent on and that did not
/// ship, so the ledger tells it apart from silent advice that did.
///
/// This text is stored data: `held` finds it in reasons written by earlier
/// runs. It must not change.
const HELD_SILENT: &str = "(held: the wiki saying nothing is not enough for this note)";
/// The fewest characters of a source Claude may be given at once. Smaller
/// parts mean a paid call for every few words.
const FEWEST_PART_CHARS: usize = 1_000;
/// A few words to try the embedding model with before anything is paid for.
const EMBEDDING_PROBE: &str = "ghost";
/// What the calls of `check-test` are filed under, as step and as source.
const TEST_STEP: &str = "check-test";
/// Tokens a local judge may write for one batch of notes: a line each.
const LOCAL_JUDGE_TOKENS: u32 = 600;
/// More chunks than one source of notes can have.
const EVERY_CHUNK: usize = 100_000;

/// The run's name in the ledger: the one given, or the time it started.
pub fn run_id(given: Option<String>) -> String {
    given
        .filter(|run| !run.trim().is_empty())
        .unwrap_or_else(spectre_core::kb::now)
}

/// The spending limits for a run: each one as given, or its default.
pub fn limits(per_call: Option<u64>, per_source: Option<u64>, per_run: Option<u64>) -> Limits {
    let default = Limits::default();
    Limits {
        per_call: per_call.unwrap_or(default.per_call),
        per_source: per_source.unwrap_or(default.per_source),
        per_run: per_run.unwrap_or(default.per_run),
    }
}

/// The part size for Claude: the one given, or the default. A size too
/// small to hold a piece of advice is refused.
pub fn part_chars(given: Option<usize>) -> Result<usize> {
    match given {
        None => Ok(claude::PART_CHARS),
        Some(chars) if chars >= FEWEST_PART_CHARS => Ok(chars),
        Some(chars) => bail!(
            "--part-chars {chars} is too small: a part has at least {FEWEST_PART_CHARS} \
             characters, or every few words become a call of their own"
        ),
    }
}

/// Makes sure the wiki check can look passages up, before anything is sent
/// to Claude: it needs the embedding model, and so Ollama.
async fn embedding_must_work(kb: &KnowledgeBase) -> Result<()> {
    kb.query_vector(EMBEDDING_PROBE)
        .await
        .map(|_| ())
        .context(
            "the wiki check needs the embedding model, and it could not be used. Nothing was \
             sent to Claude. Check that Ollama is running and try again",
        )
}

/// The notes in a document, each with the topic it is filed under, as the
/// check reads them.
fn notes_of(document: &Document) -> Vec<(String, String)> {
    document
        .sections
        .iter()
        .flat_map(|section| {
            section
                .text
                .lines()
                .map(|line| line.trim().trim_start_matches("- ").trim())
                .filter(|note| !note.is_empty())
                .map(|note| (section.heading.trim().to_lowercase(), note.to_string()))
        })
        .collect()
}

/// The decisions written down when the check itself failed: every note
/// that was waiting for it is on record as not checked, with the cause.
fn unjudged(run: &str, source: &str, notes: &[(String, String)], cause: &str) -> Vec<Decision> {
    notes
        .iter()
        .map(|(topic, note)| Decision {
            run: run.to_string(),
            source: source.to_string(),
            note: note.clone(),
            topic: topic.clone(),
            stage: "check".to_string(),
            state: State::NotChecked.as_str().to_string(),
            reason: format!("the check failed before this note was judged: {cause}"),
            passages: Vec::new(),
        })
        .collect()
}

/// Whether a stored source's notes may be sent to a judge. A model on this
/// computer may read all of them. Claude may not be sent notes taken from
/// the player's own files or filed as the player's own: those never leave
/// the computer.
pub fn may_be_judged(judge: &Judge, authority: &str, uri: &str) -> bool {
    match judge {
        Judge::Local(_) => true,
        Judge::Claude(_) => {
            authority != "user" && (uri.starts_with("http://") || uri.starts_with("https://"))
        }
    }
}

/// Stops a file on this computer from being sent to Claude. Only what was
/// read from a web address may go.
pub fn refuse_local_target(target: &str) -> Result<()> {
    if target.starts_with("http://") || target.starts_with("https://") {
        return Ok(());
    }
    bail!(
        "'{target}' is not a web address. With --claude only a source read from an http or \
         https address is sent: a file on this computer is never sent to Claude. Leave --claude \
         out and add --dry-run to see the notes a local model takes from it."
    )
}

/// Notes a local model wrote are not checked against the wiki, so they may
/// only be looked at.
pub fn local_notes_need_a_dry_run(dry_run: bool) -> Result<()> {
    if dry_run {
        return Ok(());
    }
    bail!(
        "notes written by a local model are not checked against the wiki, so they cannot be \
         stored. Add --dry-run to look at them, or --claude to have Claude write and check them."
    )
}

/// The address a source's calls and decisions are filed under. A video has
/// many addresses and is filed under one.
pub fn source_address(target: &str) -> String {
    match youtube::video_id(target) {
        Some(id) => youtube::canonical_url(&id),
        None => target.to_string(),
    }
}

fn counted(count: usize, thing: &str) -> String {
    if count == 1 {
        format!("1 {thing}")
    } else {
        format!("{count} {thing}s")
    }
}

/// The decision written down for a note the checks in code held.
fn vet_decision(run: &str, source: &str, held: &Held) -> Decision {
    Decision {
        run: run.to_string(),
        source: source.to_string(),
        note: held.note.clone(),
        topic: held.topic.clone(),
        stage: "vet".to_string(),
        state: "held".to_string(),
        reason: held.reason.clone(),
        passages: Vec::new(),
    }
}

/// The decision written down for a note the wiki check judged, whether it
/// ships or not.
fn check_decision(run: &str, source: &str, judged: &Judged) -> Decision {
    let reason = if judged.state == State::Silent && !judged.ships {
        format!("{} {HELD_SILENT}", judged.reason).trim().to_string()
    } else {
        judged.reason.clone()
    };
    Decision {
        run: run.to_string(),
        source: source.to_string(),
        note: judged.note.clone(),
        topic: judged.topic.clone(),
        stage: "check".to_string(),
        state: judged.state.as_str().to_string(),
        reason,
        passages: judged.passages.clone(),
    }
}

/// Whether a decision is about a note that did not ship.
pub fn did_not_ship(decision: &Decision) -> bool {
    match (decision.stage.as_str(), decision.state.as_str()) {
        ("check", "supported") => false,
        ("check", "silent") => decision.reason.ends_with(HELD_SILENT),
        _ => true,
    }
}

/// One held note as the summary shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldLine {
    /// "vet", or "check" with the state: "check, contradicted".
    pub stage: String,
    pub note: String,
    pub reason: String,
}

/// What came of one source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    /// Shipped because a passage says the same.
    pub supported: usize,
    /// Shipped as advice the passages say nothing on.
    pub silent: usize,
    pub held: Vec<HeldLine>,
    /// Notes whose judge call failed, so that they were never judged.
    pub not_run: usize,
    /// Why the first of those calls failed.
    pub not_run_reason: Option<String>,
    /// The calls made for this source in this run.
    pub usage: Row,
}

pub fn summarise(held: &[Held], judged: &[Judged], usage: Row) -> Summary {
    let mut summary = Summary {
        usage,
        ..Summary::default()
    };
    for held in held {
        summary.held.push(HeldLine {
            stage: "vet".to_string(),
            note: held.note.clone(),
            reason: held.reason.clone(),
        });
    }
    for judged in judged {
        match (judged.ships, judged.state) {
            (true, State::Supported) => summary.supported += 1,
            (true, _) => summary.silent += 1,
            (false, _) if judged.reason.starts_with(NOT_ASKED) => {
                summary.not_run += 1;
                summary
                    .not_run_reason
                    .get_or_insert_with(|| judged.reason.clone());
            }
            (false, state) => summary.held.push(HeldLine {
                stage: format!("check, {}", state.as_str()),
                note: judged.note.clone(),
                reason: judged.reason.clone(),
            }),
        }
    }
    summary
}

/// The summary as it is printed. A check that could not be run is said to be
/// that, and is never counted as a check that let nothing through.
pub fn summary_text(summary: &Summary) -> String {
    let mut lines: Vec<String> = Vec::new();
    let shipped = summary.supported + summary.silent;
    if summary.not_run > 0 {
        lines.push(format!(
            "The check could not be run for {}: {}.",
            counted(summary.not_run, "note"),
            summary
                .not_run_reason
                .as_deref()
                .unwrap_or(NOT_ASKED)
                .trim_end_matches('.')
        ));
        lines.push(
            "Those notes were not judged and are not stored. Run the same command again once \
             the cause is dealt with: calls that were answered are not sent a second time."
                .to_string(),
        );
    }
    if shipped > 0 {
        lines.push(format!(
            "{} shipped: {} backed by the wiki, {} advice the wiki says nothing on.",
            counted(shipped, "note"),
            summary.supported,
            summary.silent
        ));
    } else if summary.not_run == 0 {
        lines.push("No note shipped.".to_string());
    } else {
        lines.push("No other note shipped.".to_string());
    }
    if !summary.held.is_empty() {
        let by_vet = summary
            .held
            .iter()
            .filter(|held| held.stage == "vet")
            .count();
        lines.push(format!(
            "{} held: {} by the checks in code, {} by the wiki check.",
            counted(summary.held.len(), "note"),
            by_vet,
            summary.held.len() - by_vet
        ));
        // A model sometimes writes a topic and no note. It is on record, and
        // there is nothing of it to show.
        let mut empty = 0;
        for held in &summary.held {
            if held.note.trim().is_empty() {
                empty += 1;
                continue;
            }
            lines.push(format!("  [{}] {} ({})", held.stage, held.note, held.reason));
        }
        if empty > 0 {
            lines.push(format!(
                "  and {} where a note should be",
                counted(empty, "empty line")
            ));
        }
    }
    let usage = &summary.usage;
    let mut tokens = format!(
        "Tokens for this source: {} in, {} out, over {} sent.",
        usage.tokens_in,
        usage.tokens_out,
        counted(usage.calls_sent as usize, "call")
    );
    if usage.cached > 0 {
        tokens.push_str(&format!(
            " {} answered from the replies of earlier runs, at no cost.",
            counted(usage.cached as usize, "call")
        ));
    } else {
        tokens.push_str(" Nothing came from the cache.");
    }
    if usage.refused > 0 {
        tokens.push_str(&format!(
            " {} stopped by a limit before being sent.",
            counted(usage.refused as usize, "call")
        ));
    }
    if usage.failed + usage.declined > 0 {
        tokens.push_str(&format!(
            " {} failed or declined.",
            counted((usage.failed + usage.declined) as usize, "call")
        ));
    }
    lines.push(tokens);
    lines.join("\n")
}

fn progress(doing: &'static str, each: &'static str) -> impl FnMut(usize, usize) {
    move |done, total| {
        eprint!("\r{doing}: {each} {done} of {total}");
        if done == total {
            eprintln!();
        }
    }
}

fn print_notes(document: &Document) {
    println!("{}\n", document.title);
    for section in &document.sections {
        println!("{}\n{}\n", section.heading, section.text);
    }
}

/// How `add --notes --claude` is to be run.
pub struct ClaudeRun {
    pub model: String,
    pub run: String,
    pub limits: Limits,
    pub part_chars: usize,
    pub dry_run: bool,
}

/// Has Claude take notes from a web source and checks each against the
/// wiki. Every note is written to the ledger with what was decided about
/// it, and only those that ship are stored. Gives back what was stored, if
/// anything was.
pub async fn add_with_claude(
    kb: &KnowledgeBase,
    profile: &GameProfile,
    target: &str,
    options: &AddOptions,
    how: ClaudeRun,
) -> Result<Option<(Document, Ingested)>> {
    refuse_local_target(target)?;
    let terms = ingest::game_terms(kb)?;
    if terms.is_empty() {
        bail!(
            "the knowledge base holds no wiki pages for {}, so there is nothing to check notes \
             against. Run `spectre-kb sync` first.",
            profile.name
        );
    }
    let names = Names::build(&terms, &profile.names);
    embedding_must_work(kb).await?;
    let ledger = Arc::new(Ledger::open(&paths::pipeline_file()?)?);
    let writer = Writer::new(
        claude::client()?,
        how.model,
        Arc::clone(&ledger),
        how.run.clone(),
        how.limits,
    );

    let read = ingest::read(profile, target, options).await?;
    let source = read.uri.clone();
    let taken = distil::notes_with(
        &profile.name,
        &terms,
        &names,
        read,
        how.part_chars,
        |system, user| writer.write("notes", distil::PROMPT_VERSION, &source, system, user),
        progress("taking notes", "part"),
    )
    .await?;
    for held in &taken.held {
        ledger.decide(&vet_decision(&how.run, &source, held))?;
    }

    let mut document = taken.document;
    let waiting = notes_of(&document);
    let checked = check::check_with(
        kb,
        &profile.name,
        &names,
        &mut document,
        |system, user| writer.write("check", check::PROMPT_VERSION, &source, system, user),
        progress("checking against the wiki", "batch"),
    )
    .await;
    let checked = match checked {
        Ok(checked) => checked,
        Err(error) => {
            // The notes were paid for. They stay on record, held.
            for decision in unjudged(&how.run, &source, &waiting, &format!("{error:#}")) {
                ledger.decide(&decision)?;
            }
            return Err(error.context(format!(
                "the wiki check failed, so nothing was stored. The {} waiting for it are \
                 written down as not checked (see `spectre-kb held`)",
                counted(waiting.len(), "note")
            )));
        }
    };
    for judged in &checked.judged {
        ledger.decide(&check_decision(&how.run, &source, judged))?;
    }

    let usage = ledger
        .report(Some(&how.run))?
        .by_source
        .into_iter()
        .find(|(address, _)| *address == source)
        .map(|(_, row)| row)
        .unwrap_or_default();
    println!("{} (run {})", document.title, how.run);
    println!(
        "{}",
        summary_text(&summarise(&taken.held, &checked.judged, usage))
    );

    if document.sections.is_empty() {
        println!("Nothing was stored.");
        let earlier = kb
            .store
            .source_by_uri(&document.uri)?
            .filter(|stored| stored.kind == distil::KIND);
        if let Some(earlier) = earlier {
            println!(
                "Notes stored from this source by an earlier run are still stored (source {}). \
                 `spectre-kb remove {}` removes them.",
                earlier.id, earlier.id
            );
        }
        return Ok(None);
    }
    if how.dry_run {
        println!("Dry run: nothing was stored. These notes would be:\n");
        print_notes(&document);
        return Ok(None);
    }
    Ok(Some(ingest::store_notes(kb, options, document).await?))
}

/// Shows the notes a local model takes from a source, and the ones the
/// checks in code held. Nothing is stored and nothing is written down.
pub async fn show_local_notes(
    kb: &KnowledgeBase,
    profile: &GameProfile,
    ollama: &Ollama,
    model: &str,
    target: &str,
    options: &AddOptions,
) -> Result<()> {
    let terms = ingest::game_terms(kb)?;
    let names = Names::build(&terms, &profile.names);
    let taken = ingest::read_as_notes(
        profile,
        ollama,
        model,
        &terms,
        &names,
        target,
        options,
        progress("taking notes", "part"),
    )
    .await?;
    print_notes(&taken.document);
    let shown: Vec<&Held> = taken
        .held
        .iter()
        .filter(|held| !held.note.trim().is_empty())
        .collect();
    if !shown.is_empty() {
        println!("Held by the checks in code:");
        for held in shown {
            println!("  [{}] {} ({})", held.topic, held.note, held.reason);
        }
        println!();
    }
    println!("These notes were not checked against the wiki and were not stored.");
    Ok(())
}

/// The call log as a table: a line per source, then the total.
pub fn calls_report(report: &Report, in_price: f64, out_price: f64) -> String {
    if report.by_source.is_empty() {
        return "No calls are recorded.".to_string();
    }
    let line = |row: &Row, source: &str| {
        format!(
            "{:>5} {:>6} {:>7} {:>8} {:>6} {:>10} {:>10} {:>7} {:>9}  {source}",
            row.calls_sent,
            row.cached,
            row.refused,
            row.declined,
            row.failed,
            row.tokens_in,
            row.tokens_out,
            row.retries,
            format!("${:.2}", row.cost(in_price, out_price)),
        )
    };
    let mut lines = vec![format!(
        "{:>5} {:>6} {:>7} {:>8} {:>6} {:>10} {:>10} {:>7} {:>9}  source",
        "sent", "cached", "refused", "declined", "failed", "tokens in", "tokens out", "retries",
        "cost"
    )];
    for (source, row) in &report.by_source {
        lines.push(line(row, source));
    }
    lines.push(line(&report.total, "total"));
    lines.push(format!(
        "Cost at ${in_price} a million tokens in and ${out_price} a million out. Those are list \
         prices unless you gave your own: check them against the current price list."
    ));
    lines.join("\n")
}

pub fn show_calls(run: Option<&str>, in_price: f64, out_price: f64) -> Result<()> {
    let ledger = Ledger::open(&paths::pipeline_file()?)?;
    println!(
        "{}",
        calls_report(&ledger.report(run)?, in_price, out_price)
    );
    Ok(())
}

/// The notes that did not ship, in the order given (the ledger gives the
/// newest first), each with its stage, state, reason and what was read.
pub fn held_report(decisions: &[Decision]) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut under: Option<(&str, &str)> = None;
    for decision in decisions.iter().filter(|decision| did_not_ship(decision)) {
        let heading = (decision.source.as_str(), decision.run.as_str());
        if under != Some(heading) {
            if under.is_some() {
                lines.push(String::new());
            }
            lines.push(format!("{} (run {})", decision.source, decision.run));
            under = Some(heading);
        }
        let note = match decision.note.trim() {
            "" => "(an empty line where a note should be)",
            note => note,
        };
        lines.push(format!(
            "  {}, {} [{}] {note}",
            decision.stage, decision.state, decision.topic
        ));
        lines.push(format!("      why:  {}", decision.reason));
        lines.push(format!(
            "      read: {}",
            if decision.passages.is_empty() {
                "nothing".to_string()
            } else {
                decision.passages.join("; ")
            }
        ));
    }
    if lines.is_empty() {
        return "No held notes are recorded.".to_string();
    }
    lines.join("\n")
}

pub fn show_held(source: Option<&str>) -> Result<()> {
    let ledger = Ledger::open(&paths::pipeline_file()?)?;
    let source = source.map(source_address);
    println!("{}", held_report(&ledger.decisions(source.as_deref())?));
    Ok(())
}

/// The judge whose catch rate is measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Judge {
    /// Claude, by model name.
    Claude(String),
    /// A model on this computer, by its Ollama name.
    Local(String),
}

impl Judge {
    fn name(&self) -> &str {
        match self {
            Judge::Claude(model) | Judge::Local(model) => model,
        }
    }
}

/// The judge the flags ask for. `--claude` alone is Claude's default model,
/// `--claude --model` another Claude model, `--model` alone a local one.
pub fn choose_judge(claude: bool, model: Option<String>) -> Result<Judge> {
    match (claude, model) {
        (true, model) => Ok(Judge::Claude(
            model.unwrap_or_else(|| claude::DEFAULT_MODEL.to_string()),
        )),
        (false, Some(model)) => Ok(Judge::Local(model)),
        (false, None) => bail!(
            "say which judge to test: --claude for Claude, or --model <name> for an Ollama \
             model on this computer"
        ),
    }
}

/// What the check did with one note of the test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Shipped,
    Held,
    /// The judge could not be asked, so the note was never judged.
    NotRun,
}

/// One note put through the check for the test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trial {
    /// What was changed to make the note wrong, or `None` for a stored note
    /// as it is.
    pub kind: Option<Kind>,
    pub note: String,
    /// The stored note a wrong one was made from.
    pub original: String,
    pub outcome: Outcome,
}

/// How many notes of one sort were judged, and how many of them did not
/// ship.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Score {
    pub judged: usize,
    pub held: usize,
}

impl Score {
    fn count(&mut self, outcome: Outcome) {
        self.judged += 1;
        if outcome == Outcome::Held {
            self.held += 1;
        }
    }

    fn plus(self, other: Score) -> Score {
        Score {
            judged: self.judged + other.judged,
            held: self.held + other.held,
        }
    }

    /// "9 of 12 (75%)".
    fn text(&self) -> String {
        if self.judged == 0 {
            return "none were judged".to_string();
        }
        format!(
            "{} of {} ({:.0}%)",
            self.held,
            self.judged,
            self.held as f64 * 100.0 / self.judged as f64
        )
    }
}

/// The figures of one test of the check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tally {
    /// Stored notes as they are. One that did not ship is a false alarm.
    pub originals: Score,
    pub swapped: Score,
    pub number: Score,
    pub negated: Score,
    /// Notes left out of every figure because the judge could not be asked.
    pub not_run: usize,
    /// The wrong notes that shipped.
    pub let_through: Vec<Trial>,
}

pub fn tally(trials: &[Trial]) -> Tally {
    let mut tally = Tally::default();
    for trial in trials {
        if trial.outcome == Outcome::NotRun {
            tally.not_run += 1;
            continue;
        }
        let score = match trial.kind {
            None => &mut tally.originals,
            Some(Kind::SwapName) => &mut tally.swapped,
            Some(Kind::ChangeNumber) => &mut tally.number,
            Some(Kind::Negate) => &mut tally.negated,
        };
        score.count(trial.outcome);
        if trial.kind.is_some() && trial.outcome == Outcome::Shipped {
            tally.let_through.push(trial.clone());
        }
    }
    tally
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::SwapName => "swapped name",
        Kind::ChangeNumber => "changed number",
        Kind::Negate => "turned round",
    }
}

pub fn check_test_report(judge: &str, tally: &Tally) -> String {
    let mut lines = vec![format!("Judge: {judge}")];
    if tally.not_run > 0 {
        lines.push(format!(
            "The check could not be run for {} because the judge could not be asked. They are \
             left out of every figure below.",
            counted(tally.not_run, "note")
        ));
    }
    let wrong = tally.number.plus(tally.negated).plus(tally.swapped);
    lines.extend([
        format!(
            "Stored notes as they are, that did not ship (false alarms): {}",
            tally.originals.text()
        ),
        "Wrong notes that did not ship:".to_string(),
        format!("  changed number          {}", tally.number.text()),
        format!("  turned round            {}", tally.negated.text()),
        format!(
            "  those two together      {}",
            tally.number.plus(tally.negated).text()
        ),
        format!("  swapped name            {}", tally.swapped.text()),
        "A swapped name is scored apart because it can still be true: most ghosts share most \
         of what they do. Read a sample of the swapped notes that shipped before counting \
         them as misses."
            .to_string(),
    ]);
    if wrong.judged == 0 {
        lines.push("Wrong notes that shipped: not known, since no wrong note was judged.".to_string());
    } else if tally.let_through.is_empty() {
        lines.push("Wrong notes that shipped: none.".to_string());
    } else {
        lines.push(format!(
            "Wrong notes that shipped: {}",
            tally.let_through.len()
        ));
        for trial in &tally.let_through {
            let kind = trial.kind.map(kind_name).unwrap_or_default();
            lines.push(format!("  [{kind}] {}", trial.note));
            lines.push(format!("      made from: {}", trial.original));
        }
    }
    lines.join("\n")
}

/// A note of the test on its way to the check.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    kind: Option<Kind>,
    /// The topic heading the note is filed under.
    topic: String,
    note: String,
    original: String,
}

/// Wrong versions of the stored notes, all of one kind together. A wrong
/// note and the other wrong notes made from the same original are then far
/// apart, and rarely in front of the judge in the same question.
fn wrong_versions(originals: &[Candidate], names: &Names, ghosts: &[String]) -> Vec<Candidate> {
    let mut wrong: Vec<Candidate> = Vec::new();
    for kind in [Kind::SwapName, Kind::ChangeNumber, Kind::Negate] {
        for original in originals {
            wrong.extend(
                mutate::mutations_within(&original.note, names, ghosts)
                    .into_iter()
                    .filter(|mutated| mutated.kind == kind)
                    .map(|mutated| Candidate {
                        kind: Some(mutated.kind),
                        topic: original.topic.clone(),
                        note: mutated.text,
                        original: mutated.original,
                    }),
            );
        }
    }
    wrong
}

/// The candidates as a document of notes, one section each, so the check
/// gives its findings back in the same order.
fn as_document(candidates: &[Candidate]) -> Document {
    Document {
        uri: TEST_STEP.to_string(),
        kind: distil::KIND.to_string(),
        title: "Notes under test".to_string(),
        sections: candidates
            .iter()
            .map(|candidate| Section {
                heading: candidate.topic.clone(),
                text: format!("- {}", candidate.note),
            })
            .collect(),
        ..Document::default()
    }
}

fn outcome(judged: &Judged) -> Outcome {
    if judged.ships {
        Outcome::Shipped
    } else if judged.reason.starts_with(NOT_ASKED) {
        Outcome::NotRun
    } else {
        Outcome::Held
    }
}

/// Puts the candidates through the check and says what became of each.
/// Nothing is stored.
async fn put_through<W, Reply>(
    kb: &KnowledgeBase,
    game: &str,
    names: &Names,
    candidates: &[Candidate],
    doing: &'static str,
    write: &mut W,
) -> Result<Vec<Trial>>
where
    W: FnMut(String, String) -> Reply,
    Reply: Future<Output = Result<String>>,
{
    let mut document = as_document(candidates);
    let checked =
        check::check_with(kb, game, names, &mut document, write, progress(doing, "batch")).await?;
    if checked.judged.len() != candidates.len() {
        bail!(
            "the check gave back {} findings for {} notes, so they cannot be told apart",
            checked.judged.len(),
            candidates.len()
        );
    }
    Ok(candidates
        .iter()
        .zip(&checked.judged)
        .map(|(candidate, judged)| Trial {
            kind: candidate.kind,
            note: candidate.note.clone(),
            original: candidate.original.clone(),
            outcome: outcome(judged),
        })
        .collect())
}

/// The notes the knowledge base holds that this judge may read, each once,
/// with its topic heading, and how many sources of notes were left out
/// because their notes may not be sent to it.
fn stored_notes(
    kb: &KnowledgeBase,
    judge: &Judge,
    limit: Option<usize>,
) -> Result<(Vec<Candidate>, usize)> {
    let mut notes: Vec<Candidate> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut left_out = 0;
    for source in kb.store.list_sources()? {
        if source.kind != distil::KIND {
            continue;
        }
        if !may_be_judged(judge, &source.authority, &source.uri) {
            left_out += 1;
            continue;
        }
        for chunk in kb.store.leading_chunks(source.id, EVERY_CHUNK)? {
            for line in chunk.text.lines() {
                let note = line.trim().trim_start_matches("- ").trim();
                let key = note.to_lowercase();
                if note.is_empty() || seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                notes.push(Candidate {
                    kind: None,
                    topic: chunk.section.clone(),
                    note: note.to_string(),
                    original: note.to_string(),
                });
            }
        }
    }
    if let Some(limit) = limit {
        notes.truncate(limit);
    }
    Ok((notes, left_out))
}

/// The ghosts' names: the subjects of the identification facts.
fn ghost_names(kb: &KnowledgeBase) -> Result<Vec<String>> {
    let mut ghosts: Vec<String> = kb
        .store
        .facts(mediawiki::ENTITY_TRAITS)?
        .into_iter()
        .map(|(subject, _, _)| subject)
        .collect();
    ghosts.sort();
    ghosts.dedup();
    Ok(ghosts)
}

/// How `check-test` is to be run.
pub struct TestRun {
    pub judge: Judge,
    /// The most stored notes to use.
    pub limit: Option<usize>,
    pub run: String,
    pub limits: Limits,
    pub ollama_url: String,
}

/// Measures how often the check stops a wrong note. The stored notes, and
/// wrong versions made from them in code, are all put through the check
/// with the chosen judge. Nothing is stored and no decision is written
/// down; calls to Claude are logged like any other.
pub async fn check_test(kb: &KnowledgeBase, profile: &GameProfile, how: TestRun) -> Result<()> {
    if how.limit == Some(0) {
        bail!("--limit 0 leaves no notes to test with: give at least 1");
    }
    let terms = ingest::game_terms(kb)?;
    if terms.is_empty() {
        bail!(
            "the knowledge base holds no wiki pages for {}, so there is nothing to check notes \
             against. Run `spectre-kb sync` first.",
            profile.name
        );
    }
    let names = Names::build(&terms, &profile.names);
    let (originals, left_out) = stored_notes(kb, &how.judge, how.limit)?;
    if left_out > 0 {
        println!(
            "Left out {}: notes taken from your own files, or filed as your own, are not sent \
             to Claude.",
            counted(left_out, "source")
        );
    }
    if originals.is_empty() {
        bail!(
            "the knowledge base holds no notes this judge may be given. Add some first with \
             `spectre-kb add --notes --claude <address>`."
        );
    }
    if matches!(how.judge, Judge::Claude(_)) {
        embedding_must_work(kb).await?;
    }
    let wrong = wrong_versions(&originals, &names, &ghost_names(kb)?);
    eprintln!(
        "{} and {} made from them",
        counted(originals.len(), "stored note"),
        counted(wrong.len(), "wrong note")
    );

    let game = profile.name.as_str();
    let mut trials: Vec<Trial> = Vec::new();
    match &how.judge {
        Judge::Claude(model) => {
            let ledger = Arc::new(Ledger::open(&paths::pipeline_file()?)?);
            let writer = Writer::new(
                claude::client()?,
                model.clone(),
                Arc::clone(&ledger),
                how.run.clone(),
                how.limits,
            );
            let mut write = |system: String, user: String| {
                writer.write(TEST_STEP, check::PROMPT_VERSION, TEST_STEP, system, user)
            };
            trials.extend(
                put_through(kb, game, &names, &originals, "stored notes", &mut write).await?,
            );
            trials.extend(put_through(kb, game, &names, &wrong, "wrong notes", &mut write).await?);
            let used = ledger.report(Some(&how.run))?.total;
            eprintln!(
                "run {}: {} tokens in, {} out, {} sent, {} from the cache",
                how.run,
                used.tokens_in,
                used.tokens_out,
                counted(used.calls_sent as usize, "call"),
                used.cached
            );
        }
        Judge::Local(model) => {
            let ollama = Ollama::new(&how.ollama_url)?;
            let ollama = &ollama;
            let mut write = |system: String, user: String| async move {
                let messages = [ChatMessage::system(system), ChatMessage::user(user)];
                Ok(ollama
                    .write(model, &messages, LOCAL_JUDGE_TOKENS)
                    .await?
                    .text)
            };
            trials.extend(
                put_through(kb, game, &names, &originals, "stored notes", &mut write).await?,
            );
            trials.extend(put_through(kb, game, &names, &wrong, "wrong notes", &mut write).await?);
        }
    }
    println!("{}", check_test_report(how.judge.name(), &tally(&trials)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIDEO: &str = "https://www.youtube.com/watch?v=abcdefghijk";
    const JINN: &str = "A Jinn is faster when it is more than 3 m away and can see you.";
    const REVERSED: &str = "A Jinn speeds up when it is 3 m from you with the breaker on.";

    fn judged(note: &str, state: State, ships: bool, reason: &str) -> Judged {
        Judged {
            topic: "ghosts".to_string(),
            note: note.to_string(),
            state,
            reason: reason.to_string(),
            passages: vec!["Jinn - Abilities".to_string()],
            by_code: false,
            ships,
        }
    }

    fn held(note: &str, reason: &str) -> Held {
        Held {
            topic: "items".to_string(),
            note: note.to_string(),
            reason: reason.to_string(),
        }
    }

    fn trial(kind: Option<Kind>, outcome: Outcome) -> Trial {
        Trial {
            kind,
            note: "A wrong note.".to_string(),
            original: "A right note.".to_string(),
            outcome,
        }
    }

    #[test]
    fn a_file_on_this_computer_is_never_sent_to_claude() {
        assert!(refuse_local_target("https://example.com/guide").is_ok());
        assert!(refuse_local_target("http://example.com/guide").is_ok());
        for local in [
            "transcript.txt",
            "C:\\notes\\guide.pdf",
            "/home/me/guide.md",
            "file:///home/me/guide.md",
            "ftp://example.com/guide",
            "",
        ] {
            let refused = refuse_local_target(local).unwrap_err().to_string();
            assert!(refused.contains("never sent to Claude"), "{local}: {refused}");
        }
    }

    #[test]
    fn notes_from_a_local_model_are_only_shown() {
        assert!(local_notes_need_a_dry_run(true).is_ok());
        let refused = local_notes_need_a_dry_run(false).unwrap_err().to_string();
        assert!(refused.contains("not checked against the wiki"), "{refused}");
        assert!(refused.contains("cannot be stored"), "{refused}");
    }

    #[test]
    fn a_limit_flag_replaces_its_default_and_no_other() {
        let default = Limits::default();
        assert_eq!(limits(None, None, None), default);
        assert_eq!(
            limits(Some(10), None, None),
            Limits {
                per_call: 10,
                ..default
            }
        );
        assert_eq!(
            limits(None, Some(20), Some(30)),
            Limits {
                per_source: 20,
                per_run: 30,
                ..default
            }
        );
    }

    #[test]
    fn a_run_is_named_as_given_or_by_the_time() {
        assert_eq!(run_id(Some("monday".to_string())), "monday");
        let timed = run_id(None);
        assert!(timed.len() == 20 && timed.ends_with('Z'), "{timed}");
        assert_eq!(run_id(Some(" ".to_string())).len(), 20);
    }

    #[test]
    fn a_video_is_filed_under_one_address_however_it_is_written() {
        assert_eq!(
            source_address("https://youtu.be/abcdefghijk?t=10"),
            source_address(VIDEO)
        );
        assert_eq!(
            source_address("https://example.com/guide"),
            "https://example.com/guide"
        );
    }

    #[test]
    fn every_note_gets_a_decision_with_its_stage_and_state() {
        let vetted = vet_decision("run-1", VIDEO, &held("Use Salt.", "too short"));
        assert_eq!(
            (vetted.stage.as_str(), vetted.state.as_str()),
            ("vet", "held")
        );
        assert_eq!((vetted.run.as_str(), vetted.source.as_str()), ("run-1", VIDEO));
        assert_eq!(vetted.topic, "items");
        assert!(vetted.passages.is_empty());

        let shipped = check_decision(
            "run-1",
            VIDEO,
            &judged(JINN, State::Supported, true, "the page says so"),
        );
        assert_eq!(
            (shipped.stage.as_str(), shipped.state.as_str()),
            ("check", "supported")
        );
        assert_eq!(shipped.reason, "the page says so");
        assert_eq!(shipped.passages, ["Jinn - Abilities"]);

        let unjudged = check_decision(
            "run-1",
            VIDEO,
            &judged(REVERSED, State::NotChecked, false, "no verdict"),
        );
        assert_eq!(unjudged.state, "not_checked");
    }

    #[test]
    fn the_ledger_tells_what_shipped_from_what_did_not() {
        let decide = |state, ships, reason| {
            check_decision("run-1", VIDEO, &judged(JINN, state, ships, reason))
        };
        assert!(!did_not_ship(&decide(State::Supported, true, "same")));
        assert!(!did_not_ship(&decide(State::Silent, true, "not said")));
        // Silent on a note about how the game works: held, and marked so.
        let quiet = decide(State::Silent, false, "not said");
        assert_eq!(quiet.state, "silent");
        assert!(quiet.reason.starts_with("not said (held: "), "{}", quiet.reason);
        assert!(did_not_ship(&quiet));
        assert!(did_not_ship(&decide(State::Silent, false, "")));
        assert!(did_not_ship(&decide(State::Contradicted, false, "further")));
        assert!(did_not_ship(&decide(State::Conflicting, false, "two numbers")));
        assert!(did_not_ship(&decide(State::NotChecked, false, "no verdict")));
        assert!(did_not_ship(&vet_decision(
            "run-1",
            VIDEO,
            &held("Use Salt.", "too short")
        )));
    }

    #[test]
    fn the_summary_counts_what_shipped_and_lists_what_was_held() {
        let summary = summarise(
            &[held("Use Salt.", "too short to be a note")],
            &[
                judged(JINN, State::Supported, true, "same"),
                judged("Bring Incense on Nightmare.", State::Silent, true, "not said"),
                judged(REVERSED, State::Contradicted, false, "further, not nearer"),
                judged("A Jinn stays close.", State::Silent, false, "not said"),
            ],
            Row {
                calls_sent: 2,
                tokens_in: 4_321,
                tokens_out: 765,
                ..Row::default()
            },
        );
        assert_eq!((summary.supported, summary.silent), (1, 1));
        assert_eq!(summary.not_run, 0);
        let text = summary_text(&summary);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                "2 notes shipped: 1 backed by the wiki, 1 advice the wiki says nothing on.",
                "3 notes held: 1 by the checks in code, 2 by the wiki check.",
                "  [vet] Use Salt. (too short to be a note)",
                &format!("  [check, contradicted] {REVERSED} (further, not nearer)"),
                "  [check, silent] A Jinn stays close. (not said)",
                "Tokens for this source: 4321 in, 765 out, over 2 calls sent. Nothing came \
                 from the cache.",
            ]
        );
    }

    #[test]
    fn a_check_that_could_not_run_is_never_reported_as_nothing_shipped() {
        let refused = &format!("{NOT_ASKED}: not sent to Claude: over the limit");
        let summary = summarise(
            &[],
            &[
                judged(JINN, State::NotChecked, false, refused),
                judged(REVERSED, State::NotChecked, false, refused),
            ],
            Row {
                refused: 1,
                ..Row::default()
            },
        );
        assert_eq!(summary.not_run, 2);
        assert!(summary.held.is_empty());
        let text = summary_text(&summary);
        assert!(
            text.starts_with(&format!("The check could not be run for 2 notes: {NOT_ASKED}")),
            "{text}"
        );
        assert!(text.contains("over the limit"), "{text}");
        assert!(text.contains("were not judged"), "{text}");
        assert!(!text.contains("No note shipped"), "{text}");
        assert!(!text.contains("0 notes"), "{text}");
        assert!(text.contains("1 call stopped by a limit"), "{text}");
    }

    #[test]
    fn a_source_with_nothing_to_ship_says_so() {
        let text = summary_text(&summarise(&[], &[], Row::default()));
        assert!(text.starts_with("No note shipped."), "{text}");
    }

    #[test]
    fn an_empty_held_line_is_counted_and_not_listed() {
        let summary = summarise(
            &[held("", "too short to be a note"), held("Use Salt.", "too short")],
            &[],
            Row::default(),
        );
        let text = summary_text(&summary);
        assert!(text.contains("2 notes held"), "{text}");
        assert!(text.contains("  [vet] Use Salt. (too short)"), "{text}");
        assert!(text.contains("and 1 empty line where a note should be"), "{text}");
        assert!(!text.contains("[vet]  ("), "{text}");
    }

    #[test]
    fn the_summary_says_what_came_from_the_cache() {
        let summary = summarise(
            &[],
            &[judged(JINN, State::Supported, true, "same")],
            Row {
                cached: 3,
                ..Row::default()
            },
        );
        let text = summary_text(&summary);
        assert!(
            text.ends_with(
                "Tokens for this source: 0 in, 0 out, over 0 calls sent. 3 calls answered \
                 from the replies of earlier runs, at no cost."
            ),
            "{text}"
        );
    }

    #[test]
    fn the_call_log_is_a_line_per_source_and_a_total_with_the_cost() {
        let video = Row {
            calls_sent: 3,
            cached: 1,
            declined: 1,
            tokens_in: 1_000_000,
            tokens_out: 100_000,
            retries: 2,
            ..Row::default()
        };
        let page = Row {
            refused: 1,
            ..Row::default()
        };
        let report = Report {
            total: Row {
                refused: 1,
                ..video
            },
            by_source: vec![(VIDEO.to_string(), video), ("https://example.com".into(), page)],
        };
        let text = calls_report(&report, 4.0, 20.0);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 5);
        let cells = |line: &str| -> Vec<String> {
            line.split_whitespace().map(str::to_string).collect()
        };
        assert_eq!(
            cells(lines[1]),
            ["3", "1", "0", "1", "0", "1000000", "100000", "2", "$6.00", VIDEO]
        );
        assert_eq!(
            cells(lines[2]),
            ["0", "0", "1", "0", "0", "0", "0", "0", "$0.00", "https://example.com"]
        );
        assert_eq!(
            cells(lines[3]),
            ["3", "1", "1", "1", "0", "1000000", "100000", "2", "$6.00", "total"]
        );
        // The columns line up under their headings.
        assert_eq!(lines[0].find("source"), lines[3].find("total"));
        assert!(lines[4].contains("$4 a million tokens in and $20 a million out"));
        assert!(lines[4].contains("list prices"));

        assert_eq!(calls_report(&Report::default(), 4.0, 20.0), "No calls are recorded.");
    }

    #[test]
    fn the_held_list_shows_only_what_did_not_ship_with_what_was_read() {
        let mut other_run = vet_decision("run-0", VIDEO, &held("", "too short to be a note"));
        other_run.topic = "items".to_string();
        let decisions = vec![
            check_decision("run-1", VIDEO, &judged(JINN, State::Supported, true, "same")),
            check_decision(
                "run-1",
                VIDEO,
                &judged(REVERSED, State::Contradicted, false, "further, not nearer"),
            ),
            vet_decision("run-1", VIDEO, &held("Use Salt.", "too short")),
            other_run,
        ];
        let text = held_report(&decisions);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                &format!("{VIDEO} (run run-1)"),
                &format!("  check, contradicted [ghosts] {REVERSED}"),
                "      why:  further, not nearer",
                "      read: Jinn - Abilities",
                "  vet, held [items] Use Salt.",
                "      why:  too short",
                "      read: nothing",
                "",
                &format!("{VIDEO} (run run-0)"),
                "  vet, held [items] (an empty line where a note should be)",
                "      why:  too short to be a note",
                "      read: nothing",
            ]
        );
        assert_eq!(held_report(&decisions[..1]), "No held notes are recorded.");
    }

    #[test]
    fn the_judge_has_to_be_named() {
        assert_eq!(
            choose_judge(true, None).unwrap(),
            Judge::Claude(claude::DEFAULT_MODEL.to_string())
        );
        assert_eq!(
            choose_judge(true, Some("claude-x".into())).unwrap(),
            Judge::Claude("claude-x".into())
        );
        assert_eq!(
            choose_judge(false, Some("gemma".into())).unwrap(),
            Judge::Local("gemma".into())
        );
        let unnamed = choose_judge(false, None).unwrap_err().to_string();
        assert!(unnamed.contains("which judge"), "{unnamed}");
    }

    #[test]
    fn the_test_counts_wrong_notes_by_kind_and_false_alarms_apart() {
        let trials = vec![
            trial(None, Outcome::Shipped),
            trial(None, Outcome::Shipped),
            trial(None, Outcome::Shipped),
            trial(None, Outcome::Held),
            trial(Some(Kind::SwapName), Outcome::Held),
            trial(Some(Kind::SwapName), Outcome::Shipped),
            trial(Some(Kind::ChangeNumber), Outcome::Held),
            trial(Some(Kind::ChangeNumber), Outcome::Held),
            trial(Some(Kind::ChangeNumber), Outcome::Shipped),
            trial(Some(Kind::Negate), Outcome::Held),
        ];
        let tally = tally(&trials);
        assert_eq!(tally.originals, Score { judged: 4, held: 1 });
        assert_eq!(tally.swapped, Score { judged: 2, held: 1 });
        assert_eq!(tally.number, Score { judged: 3, held: 2 });
        assert_eq!(tally.negated, Score { judged: 1, held: 1 });
        assert_eq!(tally.not_run, 0);
        // An original that shipped is not a wrong note that shipped.
        let kinds: Vec<Option<Kind>> = tally.let_through.iter().map(|trial| trial.kind).collect();
        assert_eq!(kinds, [Some(Kind::SwapName), Some(Kind::ChangeNumber)]);
    }

    #[test]
    fn a_note_the_judge_could_not_be_asked_about_is_in_no_figure() {
        let trials = vec![
            trial(None, Outcome::NotRun),
            trial(Some(Kind::Negate), Outcome::NotRun),
            trial(Some(Kind::Negate), Outcome::Held),
        ];
        let tally = tally(&trials);
        assert_eq!(tally.not_run, 2);
        assert_eq!(tally.originals, Score::default());
        assert_eq!(tally.negated, Score { judged: 1, held: 1 });
        let report = check_test_report("a-judge", &tally);
        // Said before the figures it qualifies.
        let lines: Vec<&str> = report.lines().collect();
        assert!(lines[1].contains("could not be run for 2 notes"), "{report}");
        assert!(lines[1].contains("left out of every figure below"), "{report}");
        assert!(report.contains("(false alarms): none were judged"), "{report}");
        assert!(report.contains("Wrong notes that shipped: none."), "{report}");

        let asked = judged(JINN, State::NotChecked, false, "the judge gave no verdict");
        assert_eq!(outcome(&asked), Outcome::Held);
        let not_asked = judged(
            JINN,
            State::NotChecked,
            false,
            &format!("{NOT_ASKED}: the service is busy"),
        );
        assert_eq!(outcome(&not_asked), Outcome::NotRun);
        assert_eq!(
            outcome(&judged(JINN, State::Silent, true, "not said")),
            Outcome::Shipped
        );
    }

    #[test]
    fn the_test_report_scores_swapped_names_apart_and_lists_what_shipped() {
        let mut tally = Tally {
            originals: Score { judged: 40, held: 6 },
            swapped: Score { judged: 12, held: 9 },
            number: Score { judged: 20, held: 18 },
            negated: Score { judged: 0, held: 0 },
            ..Tally::default()
        };
        tally.let_through.push(Trial {
            kind: Some(Kind::ChangeNumber),
            note: "A Jinn is faster when it is more than 9 m away.".to_string(),
            original: JINN.to_string(),
            outcome: Outcome::Shipped,
        });
        let report = check_test_report("claude-x", &tally);
        let lines: Vec<&str> = report.lines().collect();
        assert_eq!(lines[0], "Judge: claude-x");
        assert!(lines[1].ends_with("(false alarms): 6 of 40 (15%)"), "{report}");
        assert_eq!(lines[3], "  changed number          18 of 20 (90%)");
        assert_eq!(lines[4], "  turned round            none were judged");
        assert_eq!(lines[5], "  those two together      18 of 20 (90%)");
        assert_eq!(lines[6], "  swapped name            9 of 12 (75%)");
        assert!(lines[7].contains("can still be true"), "{report}");
        assert!(lines[7].contains("Read a sample"), "{report}");
        assert_eq!(lines[8], "Wrong notes that shipped: 1");
        assert_eq!(
            lines[9],
            "  [changed number] A Jinn is faster when it is more than 9 m away."
        );
        assert_eq!(lines[10], format!("      made from: {JINN}"));
        assert!(!report.contains("could not be run"));

        tally.let_through.clear();
        let clean = check_test_report("claude-x", &tally);
        assert!(clean.ends_with("Wrong notes that shipped: none."), "{clean}");
    }

    fn candidate(topic: &str, note: &str) -> Candidate {
        Candidate {
            kind: None,
            topic: topic.to_string(),
            note: note.to_string(),
            original: note.to_string(),
        }
    }

    #[test]
    fn wrong_notes_swap_only_ghosts_and_stand_kind_by_kind() {
        let titles: Vec<String> = ["Jinn", "Demon", "Incense", "Salt"]
            .iter()
            .map(|title| title.to_string())
            .collect();
        let names = Names::build(&titles, &[]);
        let ghosts = vec!["Demon".to_string(), "Jinn".to_string()];
        let originals = [
            candidate("Ghosts", "A Jinn can hunt from 50% sanity when the breaker is on."),
            candidate("Items", "Incense can stop a Demon from hunting for 60 seconds."),
        ];
        let wrong = wrong_versions(&originals, &names, &ghosts);
        assert!(wrong.len() >= 4, "{wrong:?}");
        // All of one kind stand together, in the order swap, number, turn.
        let rank = |kind: Option<Kind>| match kind {
            Some(Kind::SwapName) => 0,
            Some(Kind::ChangeNumber) => 1,
            Some(Kind::Negate) => 2,
            None => 3,
        };
        let ranks: Vec<i32> = wrong.iter().map(|wrong| rank(wrong.kind)).collect();
        assert!(ranks.windows(2).all(|pair| pair[0] <= pair[1]), "{ranks:?}");
        for made in &wrong {
            assert_ne!(made.note, made.original);
            assert!(originals.iter().any(|original| original.note == made.original));
            if made.kind == Some(Kind::SwapName) {
                // A ghost stands in for a ghost, never an item.
                assert!(!made.note.contains("Salt"), "{}", made.note);
                assert!(made.note.contains("Incense") || made.topic == "Ghosts");
            }
        }
        // The same notes give the same wrong notes.
        assert_eq!(wrong, wrong_versions(&originals, &names, &ghosts));
    }

    #[test]
    fn each_note_under_test_stands_in_a_section_of_its_own() {
        let document = as_document(&[
            candidate("Ghosts", JINN),
            candidate("Ghosts", REVERSED),
            candidate("Loadout", "Bring Incense on Nightmare."),
        ]);
        assert_eq!(document.kind, distil::KIND);
        let sections: Vec<(&str, &str)> = document
            .sections
            .iter()
            .map(|section| (section.heading.as_str(), section.text.as_str()))
            .collect();
        assert_eq!(
            sections,
            [
                ("Ghosts", format!("- {JINN}").as_str()),
                ("Ghosts", format!("- {REVERSED}").as_str()),
                ("Loadout", "- Bring Incense on Nightmare."),
            ]
        );
    }

    #[test]
    fn a_test_where_no_call_was_answered_claims_nothing() {
        let trials = vec![
            trial(None, Outcome::NotRun),
            trial(Some(Kind::SwapName), Outcome::NotRun),
            trial(Some(Kind::ChangeNumber), Outcome::NotRun),
            trial(Some(Kind::Negate), Outcome::NotRun),
        ];
        let report = check_test_report("typo", &tally(&trials));
        let lines: Vec<&str> = report.lines().collect();
        assert_eq!(lines[0], "Judge: typo");
        assert!(lines[1].starts_with("The check could not be run for 4 notes"), "{report}");
        assert!(!report.contains("none were made"), "{report}");
        assert_eq!(report.matches("none were judged").count(), 5, "{report}");
        assert!(!report.contains("shipped: none"), "{report}");
        assert!(
            report.ends_with("Wrong notes that shipped: not known, since no wrong note was judged."),
            "{report}"
        );
    }

    #[test]
    fn claude_is_never_given_notes_from_the_players_own_files() {
        let claude = Judge::Claude("claude-x".into());
        let local = Judge::Local("gemma".into());
        assert!(may_be_judged(&claude, "community", VIDEO));
        assert!(may_be_judged(&claude, "official", "http://example.com/patch"));
        for (authority, uri) in [
            ("user", "file:///C:/Users/me/my-notes.txt"),
            ("community", "file:///C:/Users/me/transcript.txt"),
            ("user", VIDEO),
            ("community", "note:0123abcd"),
            ("community", ""),
        ] {
            assert!(!may_be_judged(&claude, authority, uri), "{authority} {uri}");
            assert!(may_be_judged(&local, authority, uri), "{authority} {uri}");
        }
    }

    #[test]
    fn a_part_too_small_to_hold_advice_is_refused() {
        assert_eq!(part_chars(None).unwrap(), claude::PART_CHARS);
        assert_eq!(part_chars(Some(1_000)).unwrap(), 1_000);
        assert_eq!(part_chars(Some(6_000)).unwrap(), 6_000);
        for small in [0, 1, 999] {
            let refused = part_chars(Some(small)).unwrap_err().to_string();
            assert!(refused.contains("too small"), "{refused}");
            assert!(refused.contains("at least 1000"), "{refused}");
        }
    }

    #[test]
    fn notes_waiting_for_a_check_that_failed_are_written_down_as_not_checked() {
        let document = Document {
            sections: vec![
                Section {
                    heading: "Ghosts".into(),
                    text: format!("- {JINN}\n\n- {REVERSED}"),
                },
                Section {
                    heading: "Loadout".into(),
                    text: "- Bring Incense on Nightmare.".into(),
                },
            ],
            ..Document::default()
        };
        let waiting = notes_of(&document);
        assert_eq!(
            waiting,
            [
                ("ghosts".to_string(), JINN.to_string()),
                ("ghosts".to_string(), REVERSED.to_string()),
                ("loadout".to_string(), "Bring Incense on Nightmare.".to_string()),
            ]
        );
        let decisions = unjudged("run-1", VIDEO, &waiting, "Ollama is not running");
        assert_eq!(decisions.len(), 3);
        for (decision, (topic, note)) in decisions.iter().zip(&waiting) {
            assert_eq!((&decision.topic, &decision.note), (topic, note));
            assert_eq!(
                (decision.stage.as_str(), decision.state.as_str()),
                ("check", "not_checked")
            );
            assert_eq!((decision.run.as_str(), decision.source.as_str()), ("run-1", VIDEO));
            assert!(decision.reason.contains("Ollama is not running"), "{}", decision.reason);
            assert!(did_not_ship(decision));
        }
        assert!(unjudged("run-1", VIDEO, &[], "cause").is_empty());
    }
}
