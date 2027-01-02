//! `spectre-kb`: manage a game's knowledge base without launching the game.

use std::io::Write;

mod claude;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use spectre_core::answer::Answerer;
use spectre_core::game::{self, GameProfile};
use spectre_core::ingest::{self, AddOptions};
use spectre_core::kb::pack::{self, PackInfo};
use spectre_core::kb::{Ingested, KnowledgeBase};
use spectre_core::ollama::Ollama;
use spectre_core::settings::Settings;
use spectre_core::trace::{self, Trace};
use spectre_core::{identify, paths, setup, telemetry};

#[derive(Parser)]
#[command(name = "spectre-kb", version, about = "Manage SPECTRE knowledge bases")]
struct Cli {
    /// Game profile id. Defaults to the game chosen in settings.
    #[arg(long, global = true)]
    game: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Download models and import the game's default sources.
    Setup,
    /// Show what is installed and what is missing.
    Status,
    /// Import or refresh the game's default sources (wiki, patch notes).
    Sync,
    /// Add a web page, YouTube video or local file.
    Add {
        /// A web address or a file path.
        target: String,
        /// Keep notes of the advice and facts in it instead of its text.
        /// For videos and forum threads: nothing of the original is stored
        /// but its address.
        #[arg(long)]
        notes: bool,
        /// With --notes: have Claude take the notes and check each against
        /// the wiki, dropping the ones the wiki contradicts. Sends the
        /// source's text to Anthropic, and needs `ant auth login` or
        /// ANTHROPIC_API_KEY. Without this, a local Ollama model takes the
        /// notes and nothing is checked.
        #[arg(long)]
        claude: bool,
        /// With --notes: the model that takes the notes, instead of the
        /// chat model in settings (or of Claude's default with --claude).
        #[arg(long)]
        model: Option<String>,
        /// With --notes: show the notes without storing anything.
        #[arg(long = "dry-run")]
        dry_run: bool,
        #[command(flatten)]
        meta: Meta,
    },
    /// Add a note of your own.
    Note {
        text: String,
        #[command(flatten)]
        meta: Meta,
    },
    /// List stored sources.
    List {
        /// Only sources whose title or address contains this text.
        filter: Option<String>,
    },
    /// Re-read one source (by id), or every individually added source.
    Update { id: Option<i64> },
    /// Remove a source by id.
    Remove { id: i64 },
    /// Show the chunks retrieved for a question, without asking the model.
    Search { question: String },
    /// Show how the most recent questions were handled, stage by stage.
    Trace {
        /// How many questions to show.
        #[arg(short = 'n', long, default_value_t = 3)]
        count: usize,
        /// Also print the full prompt sent to the model.
        #[arg(long)]
        prompt: bool,
    },
    /// Ask a question, exactly as the overlay would. Several questions are
    /// asked in turn as one conversation, so follow-ups can be tried.
    Ask {
        #[arg(required = true)]
        questions: Vec<String>,
        /// Use this Ollama model instead of the one in settings, to compare.
        #[arg(long)]
        model: Option<String>,
    },
    /// Show the identification table read from the wiki.
    Table,
    /// Re-embed everything after changing the embedding model.
    Reindex,
    /// Build or look at a knowledge pack: a ready-made knowledge base that
    /// SPECTRE can download instead of building its own.
    Pack {
        #[command(subcommand)]
        command: PackCommand,
    },
    /// Look at what is shared with the developer. This tool sends nothing
    /// itself: only the app does, and only once you have agreed to it.
    Telemetry {
        #[command(subcommand)]
        command: TelemetryCommand,
    },
}

#[derive(Subcommand)]
enum PackCommand {
    /// Pack this computer's knowledge base for the game. Your own notes and
    /// files are left out. Point SPECTRE_DATA_DIR at the knowledge base to
    /// pack when it is not your own.
    Build {
        /// Folder for the pack, its manifest.json and SHA256SUMS.txt.
        #[arg(long)]
        out: std::path::PathBuf,
        /// Counts up with each pack built for the same game version.
        #[arg(long, default_value_t = 1)]
        build: u32,
    },
    /// Check a pack file and show what it holds. Nothing is installed.
    Info { file: std::path::PathBuf },
}

#[derive(Subcommand)]
enum TelemetryCommand {
    /// Show whether sharing is on, this install's id, where this build can
    /// send to, and how much is waiting to be sent.
    Status,
}

#[derive(Args)]
struct Meta {
    #[arg(long)]
    title: Option<String>,
    /// official, wiki, community or user.
    #[arg(long)]
    authority: Option<String>,
    /// Knowledge category id (see the game profile).
    #[arg(long)]
    category: Option<String>,
    /// Game version this source applies to.
    #[arg(long = "game-version")]
    game_version: Option<String>,
    /// Publication date, ISO 8601.
    #[arg(long)]
    published: Option<String>,
    /// Original address of a local file, stored instead of its path.
    #[arg(long)]
    url: Option<String>,
}

impl From<Meta> for AddOptions {
    fn from(meta: Meta) -> Self {
        AddOptions {
            title: meta.title,
            authority: meta.authority,
            category: meta.category,
            game_version: meta.game_version,
            published_at: meta.published,
            url: meta.url,
        }
    }
}

fn print_pack(info: &PackInfo) {
    println!("{} {}  built {}", info.game, info.version, info.built_at);
    println!(
        "layout {}, vectors from {}, content {}",
        info.schema_version, info.embedding_model, info.content
    );
    let sources: Vec<String> = info
        .sources
        .iter()
        .map(|(kind, count)| format!("{count} {kind}"))
        .collect();
    println!("{} passages from {}", info.passages, sources.join(", "));
}

fn open_kb(settings: &Settings, profile: &GameProfile) -> Result<KnowledgeBase> {
    KnowledgeBase::open(
        &profile.id,
        Ollama::new(&settings.ollama_url)?,
        &settings.embedding_model,
    )
}

fn describe(outcome: &Ingested) -> String {
    match outcome {
        Ingested::Added { chunks } => format!("added ({chunks} chunks)"),
        Ingested::Updated { chunks } => format!("updated ({chunks} chunks)"),
        Ingested::Unchanged => "unchanged".to_string(),
        Ingested::Duplicate { of } => format!("skipped: same content as {of}"),
        Ingested::Empty => "skipped: no text found".to_string(),
    }
}

fn print_status(status: &setup::Status) {
    let mark = |ok: bool| if ok { "ok     " } else { "MISSING" };
    println!("{} Ollama reachable", mark(status.ollama_reachable));
    println!("{} chat model", mark(status.chat_model_ready));
    println!("{} embedding model", mark(status.embedding_model_ready));
    println!("{} whisper model", mark(status.whisper_model_ready));
    println!(
        "{} knowledge base ({} sources, {} chunks)",
        mark(status.kb_chunks > 0),
        status.kb_sources,
        status.kb_chunks
    );
}

fn print_telemetry_status(status: &telemetry::Status) {
    let sharing = match status.share_usage {
        Some(true) => "on",
        Some(false) => "off",
        None => "not asked yet (nothing is sent until you answer in SPECTRE settings)",
    };
    let sink = |is_configured: bool| {
        if is_configured {
            "configured"
        } else {
            "not in this build"
        }
    };
    println!("sharing            {sharing}");
    println!("install id         {}", status.install_id);
    println!("PostHog            {}", sink(status.has_posthog));
    println!("evaluation system  {}", sink(status.has_eval));
    println!(
        "waiting to send    {} events, {} traces",
        status.queued.posthog, status.queued.eval
    );
}

fn print_trace(record: &Trace, with_prompt: bool) {
    println!(
        "=== {}  ({} ms, answered by: {})",
        record.at, record.total_ms, record.route
    );
    println!("question   {}", record.question);
    if let Some(heard) = &record.heard {
        println!(
            "voice      {} ms recorded, {} live passes averaging {} ms, final transcript took {} ms",
            heard.recording_ms,
            heard.live_passes,
            heard.live_ms / u64::from(heard.live_passes.max(1)),
            heard.transcribe_ms
        );
    }
    if let (Some(before), Some(after)) = (&record.progress_before, &record.progress_after) {
        let show = |progress: &spectre_core::progress::Progress| {
            format!(
                "confirmed [{}] ruled out [{}] notes {}",
                progress.evidence.confirmed.join(", "),
                progress.evidence.ruled_out.join(", "),
                progress.notes.len()
            )
        };
        println!("memory     before: {}", show(before));
        println!("           after:  {}", show(after));
    }
    if record.route == "model" {
        match &record.search_query {
            Some(query) => println!(
                "searched   {query}  (rewritten in {} ms)",
                record.rewrite_ms
            ),
            None => println!(
                "searched   the question as spoken (no usable rewrite, {} ms)",
                record.rewrite_ms
            ),
        }
    }
    for passage in &record.passages {
        println!(
            "  [{}] {:.3}  {}{}  ({}, {} chars, via {})",
            passage.index,
            passage.score,
            passage.title,
            if passage.section.is_empty() || passage.section == passage.title {
                String::new()
            } else {
                format!(" - {}", passage.section)
            },
            passage.authority,
            passage.chars,
            passage.found_by
        );
    }
    if let Some(model) = &record.model {
        println!("model      {model}, {} messages sent", record.prompt.len());
    }
    if with_prompt {
        for message in &record.prompt {
            println!("--- {} ---\n{}", message.role, message.content);
        }
        println!("---");
    }
    if let Some(stats) = &record.stats {
        println!(
            "           stopped: {}; {} prompt tokens in {} ms, {} reply tokens in {} ms, load {} ms",
            stats.stop_reason, stats.prompt_tokens, stats.prompt_ms, stats.reply_tokens, stats.reply_ms, stats.load_ms
        );
    }
    if let Some(raw) = &record.raw_reply {
        println!("raw reply  {}", raw.trim().replace('\n', "\n           "));
    }
    for change in &record.cleanup {
        println!("cleanup    {change}");
    }
    if let Some(answer) = &record.answer {
        println!("answer     {}", answer.replace('\n', "\n           "));
    }
    if let Some(error) = &record.error {
        println!("ERROR      {error}");
    }
    println!();
}

async fn sync(settings: &Settings, profile: &GameProfile) -> Result<()> {
    let kb = open_kb(settings, profile)?;
    let report = ingest::sync_defaults(&kb, profile, |line| println!("{line}")).await?;
    println!("{}", report.summary());
    for (title, reason) in &report.failed {
        println!("  failed: {title}: {reason}");
    }
    if report.failed.is_empty() {
        Ok(())
    } else {
        bail!("{} source(s) failed to import", report.failed.len())
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut settings = Settings::load()?;
    if let Some(game) = cli.game {
        settings.game = game;
    }
    let profile = game::load_profile(&settings.game)?;

    match cli.command {
        Command::Setup => {
            let ollama = Ollama::new(&settings.ollama_url)?;
            // Left running on purpose: the sync below needs it, and so will the app.
            setup::ensure_ollama_installed(|line| println!("{line}")).await?;
            let _started = setup::ensure_ollama_running(&ollama).await?;
            setup::ensure_ollama_models(&settings, |line| println!("{line}")).await?;
            setup::ensure_whisper_model(&settings, |line| println!("{line}")).await?;
            sync(&settings, &profile).await?;
            print_status(&setup::status(&settings).await?);
        }
        Command::Status => print_status(&setup::status(&settings).await?),
        Command::Sync => sync(&settings, &profile).await?,
        Command::Add {
            target,
            notes,
            claude,
            model,
            dry_run,
            meta,
        } => {
            let kb = open_kb(&settings, &profile)?;
            if !notes && (claude || dry_run || model.is_some()) {
                bail!("--claude, --model and --dry-run go with --notes");
            }
            let (document, outcome) = if notes {
                let options: AddOptions = meta.into();
                let report = |done: usize, total: usize| {
                    eprint!("\rtaking notes: part {done} of {total}");
                    if done == total {
                        eprintln!();
                    }
                };
                let document = if claude {
                    let client = claude::client()?;
                    let model = model.unwrap_or_else(|| claude::DEFAULT_MODEL.to_string());
                    let terms = ingest::game_terms(&kb)?;
                    let read = ingest::read(&profile, &target, &options).await?;
                    let mut document = ingest::distil::notes_with(
                        &profile.name,
                        &terms,
                        read,
                        claude::PART_CHARS,
                        |system, user| claude::write(&client, &model, system, user),
                        report,
                    )
                    .await?;
                    let names = spectre_core::names::Names::build(&terms, &profile.names);
                    let checked = ingest::check::check_with(
                        &kb,
                        &profile.name,
                        &names,
                        &mut document,
                        |system, user| claude::write(&client, &model, system, user),
                        |done, total| {
                            eprint!("\rchecking against the wiki: {done} of {total}");
                            if done == total {
                                eprintln!();
                            }
                        },
                    )
                    .await?;
                    let ships = checked.judged.iter().filter(|judged| judged.ships).count();
                    eprintln!(
                        "{ships} notes kept, {} held back",
                        checked.judged.len() - ships
                    );
                    for held in checked.judged.iter().filter(|judged| !judged.ships) {
                        eprintln!(
                            "  held ({}): {} ({})",
                            held.state.as_str(),
                            held.note,
                            held.reason
                        );
                    }
                    document
                } else {
                    let ollama = Ollama::new(&settings.ollama_url)?;
                    let model = model.unwrap_or_else(|| settings.chat_model.clone());
                    ingest::read_as_notes(
                        &profile,
                        &ollama,
                        &model,
                        &ingest::game_terms(&kb)?,
                        &target,
                        &options,
                        report,
                    )
                    .await?
                };
                if dry_run {
                    println!("{}\n", document.title);
                    for section in &document.sections {
                        println!("{}\n{}\n", section.heading, section.text);
                    }
                    return Ok(());
                }
                ingest::store_notes(&kb, &options, document).await?
            } else {
                ingest::add(&kb, &profile, &target, &meta.into()).await?
            };
            println!(
                "{} [{}]: {}",
                document.title,
                document.kind,
                describe(&outcome)
            );
        }
        Command::Note { text, meta } => {
            let kb = open_kb(&settings, &profile)?;
            let (document, outcome) = ingest::add_note(&kb, &profile, &text, &meta.into()).await?;
            println!("{}: {}", document.uri, describe(&outcome));
        }
        Command::List { filter } => {
            let kb = open_kb(&settings, &profile)?;
            let filter = filter.map(|text| text.to_lowercase());
            let mut shown = 0;
            for source in kb.store.list_sources()? {
                let haystack = format!("{} {}", source.title, source.uri).to_lowercase();
                if filter.as_ref().is_some_and(|text| !haystack.contains(text)) {
                    continue;
                }
                shown += 1;
                println!(
                    "{:>5}  {:<10} {:<9} {:<10} {:<9} {}  <{}>",
                    source.id,
                    source.kind,
                    source.authority,
                    source.category.as_deref().unwrap_or("-"),
                    source.game_version.as_deref().unwrap_or("-"),
                    source.title,
                    source.uri,
                );
            }
            let stats = kb.store.stats()?;
            println!(
                "{shown} shown; {} sources, {} chunks in total",
                stats.sources, stats.chunks
            );
        }
        Command::Update { id } => {
            let kb = open_kb(&settings, &profile)?;
            let sources = match id {
                Some(id) => vec![kb
                    .store
                    .source_by_id(id)?
                    .with_context(|| format!("no source {id}"))?],
                // Collections (wiki, Steam news) are refreshed by `sync`.
                None => kb
                    .store
                    .list_sources()?
                    .into_iter()
                    .filter(|s| s.origin.is_none())
                    .collect(),
            };
            let mut failures = 0;
            for source in sources {
                match ingest::update(&kb, &profile, &source).await {
                    Ok(outcome) => println!("{}: {}", source.title, describe(&outcome)),
                    Err(err) => {
                        failures += 1;
                        println!("{}: failed: {err:#}", source.title);
                    }
                }
            }
            if failures > 0 {
                bail!("{failures} source(s) could not be updated");
            }
        }
        Command::Remove { id } => {
            let kb = open_kb(&settings, &profile)?;
            let source = kb
                .store
                .source_by_id(id)?
                .with_context(|| format!("no source {id}"))?;
            kb.store.remove_source(id)?;
            println!("removed {}", source.title);
        }
        Command::Search { question } => {
            let kb = open_kb(&settings, &profile)?;
            let pinned = Some(settings.game_version.as_str()).filter(|v| !v.is_empty());
            for hit in kb.search(&question, settings.top_k, pinned).await? {
                println!(
                    "--- {:.4}  {} - {}  ({}, {})\n{}\n",
                    hit.score,
                    hit.source.title,
                    hit.section,
                    hit.source.authority,
                    hit.source.game_version.as_deref().unwrap_or("no version"),
                    hit.text
                );
            }
        }
        Command::Ask { questions, model } => {
            if let Some(model) = model {
                settings.chat_model = model;
            }
            let answerer = Answerer::new(&settings, profile)?.without_saved_progress();
            let several = questions.len() > 1;
            for question in questions {
                if several {
                    println!("\n> {question}");
                }
                let answer = answerer
                    .answer(&question, None, |token| {
                        print!("{token}");
                        let _ = std::io::stdout().flush();
                    })
                    .await?;
                println!("\n");
                for source in &answer.sources {
                    println!(
                        "{} [{}] {}{} ({}) <{}>",
                        if source.cited { "*" } else { " " },
                        source.index,
                        source.title,
                        if source.section.is_empty() || source.section == source.title {
                            String::new()
                        } else {
                            format!(" - {}", source.section)
                        },
                        source.authority,
                        source.uri
                    );
                }
            }
        }
        Command::Trace { count, prompt } => {
            println!("Traces are kept in {}\n", trace::dir()?.display());
            let traces = trace::recent(count)?;
            if traces.is_empty() {
                println!("No questions have been traced yet.");
            }
            for record in &traces {
                print_trace(record, prompt);
            }
        }
        Command::Table => {
            let kb = open_kb(&settings, &profile)?;
            let identification = profile
                .identification
                .as_ref()
                .context("this game profile has no identification table")?;
            for entry in &identify::table(&kb.store, identification)? {
                let extra = if entry.extra.is_empty() {
                    String::new()
                } else {
                    format!(" (always also: {})", entry.extra.join(", "))
                };
                println!("{:<16} {}{extra}", entry.entity, entry.traits.join(", "));
            }
            let table = identify::table(&kb.store, identification)?;
            println!("{} entries", table.len());
        }
        Command::Telemetry {
            command: TelemetryCommand::Status,
        } => print_telemetry_status(&telemetry::status(&settings)?),
        Command::Pack {
            command: PackCommand::Build { out, build },
        } => {
            let built = pack::build(&paths::kb_file(&profile.id)?, &profile.id, build, &out)?;
            print_pack(&built.manifest.pack);
            println!(
                "{}  {:.1} MB  sha256 {}",
                built.pack_file.display(),
                built.manifest.size as f64 / 1_048_576.0,
                built.manifest.sha256
            );
            if built.left_out > 0 {
                println!("left out {} of your own sources", built.left_out);
            }
        }
        Command::Pack {
            command: PackCommand::Info { file },
        } => {
            // Unpacked beside the system's other temporary files and removed
            // again: the same checks an install makes, without installing.
            let scratch = std::env::temp_dir().join(format!("spectre-pack-{}.sqlite", std::process::id()));
            let checked = pack::unpack(&file, &profile.id, &scratch);
            let _ = std::fs::remove_file(&scratch);
            print_pack(&checked?);
            let (size, sha256) = pack::size_and_hash(&file)?;
            println!("{:.1} MB  sha256 {sha256}", size as f64 / 1_048_576.0);
        }
        Command::Reindex => {
            let kb = open_kb(&settings, &profile)?;
            let total = kb
                .reindex(|done, total| {
                    print!("\r{done}/{total}");
                    let _ = std::io::stdout().flush();
                })
                .await?;
            println!(
                "\nre-embedded {total} chunks with {}",
                settings.embedding_model
            );
        }
    }
    Ok(())
}
