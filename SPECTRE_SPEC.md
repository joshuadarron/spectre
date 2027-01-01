# SPECTRE

Local Gaming AI Assistant — Project Specification

- **Project name:** SPECTRE
- **Application ID:** spectre
- **Initial game integration:** Phasmophobia
- **AI backend:** Ollama
- **Architecture:** Desktop application with local AI; usage data and question traces are shared with consent
- **Version:** 0.2.0
- **Status:** Working build; specification revised 2026-12-30 to match it

This revision folds in every decision made while building the first version. Where the build differs from the original specification, the build's behaviour is described and the change is listed in section 13.

## 1. Project Overview

SPECTRE is a voice-activated AI gaming coach that runs locally. The player holds a key and talks; SPECTRE shows what it heard as they speak, and answers in a small overlay.

Its main job is **coaching**: answer the question, then say what to do next. It is a back-and-forth conversation with memory of the current investigation, not a lookup tool that recites facts.

Its initial purpose is to assist players with Phasmophobia by referencing a locally maintained knowledge base containing wiki pages, YouTube videos and transcripts, documents, guides, patch notes, and community research.

Additional games are supported through game profiles (`games/<id>.toml`), each with its own knowledge base.

### The experiment

SPECTRE is also an experiment: build a video game coaching assistant and improve it from measured, real use, starting on day one. Phasmophobia is the first game because it is an independent game with a small community; the same approach is meant to move to other games. The rule that follows from this is that every interaction is captured from the first release, because data that was never collected cannot be recovered later. Section 16 describes what is collected and where it goes; section 17 describes how answers are graded.

## 2. Application Lifecycle

SPECTRE must only operate while the configured game is running.

### Requirements

- Detect when Phasmophobia launches.
- Automatically launch SPECTRE when the game starts.
- Keep SPECTRE available while the game is running.
- Automatically terminate SPECTRE when the game exits.
- Detect unexpected game termination or crashes.
- Prevent multiple SPECTRE instances.
- Never record audio unless explicitly activated by the user.

### Watcher

A lightweight watcher (`spectre-watcher`) may run independently, started at sign-in when the player enables autostart. The full assistant must not remain active when the game is closed.

- "Start with the game" is a saved choice (`start_with_game` in settings). Each time the app starts it repairs the sign-in entry from that choice: it points the entry at the current watcher and starts the watcher. An update or a reinstall therefore does not switch it off. Only the player switches it off.
- An install from before the choice was saved takes it from the sign-in entry it already has.

- A game session is identified by the game process's identity (process id and start time), not just its name.
- If the game restarts quickly, the running assistant is adopted by the new session.
- If the player quits SPECTRE during a session, it is not relaunched until the next game session.

### Settings-only mode

`spectre --settings` opens the settings window without the game. Because only one instance may run, a settings-only process is **promoted** to the full assistant when the game starts, rather than blocking it.

## 3. Overlay Interface

### Position and appearance

- Position: Top-right corner of the primary display.
- Frameless window.
- Transparent background outside message bubbles.
- Always-on-top behavior.
- Minimal visual footprint.
- Dark, gaming-oriented aesthetic by default; a light theme can be chosen in settings. The overlay follows that setting, never the operating system's theme, because it sits on a game and not on a page.
- Palette: a dark grey field, purple as the supporting colour (bubble borders, list markers, source labels) and lime as the accent (active state, citation numbers, primary buttons). The light theme is eggshell, not white, and uses a deep green wherever lime would be text.
- Branding: SPECTRE, with the hooded-figure icon in the status pill, the window, the tray and the installer.
- Size: configurable scale (default 1.0), applied immediately when settings are saved.

### Exchanges

Each exchange is **one bubble**: the player's question on a line starting with `›`, and the answer beneath it. The player's words do not get a bubble of their own.

- New exchanges appear at the top; existing ones move down.
- New exchanges fade in.
- Smooth vertical movement when new exchanges arrive.
- Avoid excessive animation or distraction.

### The recording bubble

1. **Key pressed:** a new bubble opens showing a red "Recording" line and nothing else.
2. **Player starts talking:** the `›` line appears in the same bubble and the words type out letter by letter as they are spoken.
3. **Key released:** "Recording" disappears at once and loading dots take its place until the answer starts.
4. **Key pressed again:** a fresh bubble opens and the sequence repeats.

While a bubble is showing recording or loading state, the separate status pill is hidden. A recording that comes to nothing (too short, silent, nothing understood) removes its bubble and shows a short notice.

### The chat log mirrors the model's memory

The overlay shows exactly the exchanges the model still remembers (setting: "Exchanges remembered", default 4).

- Older exchanges are drawn fainter, down to half strength for the oldest.
- When a new exchange pushes one out of the model's memory, it dims away and the gap closes, so the player sees it being phased out of context.

### Visibility

- After an answer the overlay stays for a few seconds (configurable, default 8) and then fades out.
- A second hotkey shows the chat log on demand and keeps it open until pressed again.
- Anything new (a question, a notice) brings a hidden overlay back.

### Answer formatting

Answers are Markdown and rendered as such.

- Anything listed is a numbered or bulleted list.
- Larger sets of data use tables.
- Checklists use task-list checkboxes; ruled-out items are struck through.
- Source citations are small superscript numbers, with the cited sources named under the answer.

### Animation specifications

- Fade-in opacity: 0 to 1.
- Initial vertical offset: -12px.
- Final vertical offset: 0px.
- Animation duration: 200–300ms.
- Easing: ease-out.
- Leaving exchanges: dim first, then close up (about 900ms).
- Respect reduced-motion preferences.

## 4. Voice Interaction

### Primary interaction sequence

1. Player holds the recording hotkey while the game is focused.
2. SPECTRE stops any speech in progress and begins recording.
3. A running transcript appears in the recording bubble as the player speaks.
4. Player releases the key; recording stops.
5. The whole recording is transcribed locally.
6. The question goes to the answer pipeline (section 5).
7. The answer streams into the bubble.
8. Previous exchanges shift downward.

### Hotkeys

- Recording hotkey and chat-log hotkey are both configurable.
- Hotkeys are registered **only while the game's window has focus**. Tabbed out to the desktop, the keys type normally and nothing records. Losing focus mid-recording cancels the recording.
- Recording mode is configurable: push-to-talk (default) or toggle. Toggle mode can stop after a period of silence.
- A recording has a maximum length (default 30 seconds).
- Pressing the hotkey while an answer is still being written does nothing, unless the answer is stuck. An answer counts as stuck when it has shown nothing for 30 seconds, or has shown its first words and then nothing new for 8 seconds. A new press then gives it up ("Stopped waiting for that answer.") and records the next question.

### Live transcription

- whisper.cpp works on whole recordings, so the running transcript is produced by quick repeated passes over the audio.
- Only the last few seconds are re-listened to each pass; earlier audio is settled at a quiet gap between words, so passes do not slow down as the player talks.
- Live passes skip the game-vocabulary prompt (it doubles their time); the final pass uses it.
- The overlay types new words at a pace that spreads them over the time until the next pass. Revised words are corrected at once.
- The final transcript uses the same quick method on the whole recording. The thorough method took 6 to 13 seconds with a game using the processor.

### Requirements

- Recording must be locally processed.
- Microphone recording must stop when the game exits.
- Handle empty, too-short and silent recordings and transcription errors with a short notice.
- Silence is detected before transcription, because whisper invents words when given silence.

## 5. AI Backend

Ollama is the local LLM runtime. Defaults: `gemma4:e4b` for chat, `nomic-embed-text` for embeddings. Requests use a low temperature and disable out-loud reasoning so the first words arrive quickly.

A model reply that stalls times out: after 60 seconds with nothing received (before the first piece or between two pieces), or 120 seconds for the whole reply. The player is told the model took too long and can ask again.

### Answer pipeline

Every message takes one of two paths.

**Computed replies (no model).** Used where the answer must be complete and exact:

- **Evidence table:** when the player reports or asks about evidence, the ghosts that still fit are looked up from the wiki's own facts, with the next evidence worth checking.
- **Checklist:** "what do we have so far?" returns confirmed, ruled-out and untested evidence, plus anything else noted.
- **Note:** a plain report ("we found the bone") is acknowledged and remembered.
- **Fresh start:** "new contract" and similar clear the investigation's memory.
- **Undo:** "undo" or "scratch that" takes back the last change to the memory.

**Model replies.** Everything else:

1. The model rewrites the player's message as a short search, using the last two exchanges to resolve what it refers to. A self-contained question is searched as asked.
2. The knowledge base is searched for both the rewrite and the player's own words. Results are taken turn about, own words first.
3. The model receives the numbered passages, the investigation so far, the earlier exchanges (without their citation numbers) and the question.
4. The reply streams to the overlay.

### Coaching behaviour

- Answer the question directly, then say what to do.
- End with a line starting **Next:** giving the single most useful thing to do now, taken from the sources. If the sources offer nothing, the line is left out; a "Next:" with nothing after it is removed.
- Build on what the player says back. Never give the same answer twice; if a suggestion is done or did not help, offer a different one or say the sources have nothing more.
- Tone is friendly, helpful and encouraging. No banter, teasing or slang.

### Grounding

- Answer only from the retrieved passages and the player's own reports, with citations.
- Prioritise retrieved source material over the model's general knowledge.
- Do not present unsupported guesses as fact. When no source covers the question, say so plainly.
- Provide source references with every sourced answer.

### Conversation memory

The model remembers the last N exchanges (default 4, the same number the overlay shows).

### Investigation memory

Progress is remembered between questions and across a restart, per game.

- **Remembered:** evidence confirmed and ruled out, and plain reports of things done.
- **Not remembered as a note:** replies to the coach such as "I've already done that" or "I tried it". They only mean something next to the answer they respond to, so they go to the model as conversation.
- **After 20 minutes without a word:** evidence is kept and the player is asked whether it still stands ("You had this evidence from before… has anything changed, or is that still it?"). Passing notes are dropped.
- **After 6 hours:** everything is forgotten.
- "New contract" (and similar phrases) clears it at once.

What a message is (a report, a question, a statement that the player is starting over) is worked out before the memory is touched, by deterministic code with no model call.

- **Only a plain report writes evidence.** A question is answered and never changes the memory: evidence named in a question is looked up, not stored.
- **Every change is announced** at the start of the reply, whichever path answers: "Noted: **Ghost Orb**.", "Ruled out: **Spirit Box**.", "Fresh start".
- **Unclear wording gets a short question.** When an evidence name is heard without whether it was found, nothing is stored and the player is asked; a plain "yes" then confirms it.
- **Undo.** "Undo", "scratch that" and similar, as the whole message, put back what was noted before the last change, a fresh start included. It goes one step back.
- **A new investigation starts only when the player says so plainly.** The whole message has to be that statement, with at most a closing question such as "what should I look for first?". A question that holds the same words ("how do I reset the breaker"), a denial ("don't start over") or a passing mention clears nothing.

### Model choice

The default is `gemma4:e4b` (a 6.6 GB download, about 4.8 GB of graphics memory in use). It was chosen from a benchmark of nine models under 10 GB on 45 Phasmophobia questions run through the real pipeline, the five leaders twice: it scored level with `qwen3.5:9b` and the earlier default `qwen3.5:4b` (82%, 83% and 80%), with the fewest false claims and wrong answers, answers in under a second with the game closed, and uses about 2 GB less graphics memory than `qwen3.5:9b`. `gemma4:12b-it-qat` scored highest (85%) but needs 8.2 GB of graphics memory and over 2 seconds. None of this was measured with the game running. The earlier default, `gemma3:4b`, is fast (1 to 4 seconds) but weak at multi-turn coaching: it echoes the player's words, drifts from the question and sometimes gets advice backwards. `qwen3.5:9b` coached correctly in the same tests at 3 to 6.5 seconds with the game closed and 7 to 12 seconds with it running, and needs more graphics memory. The chat model is a setting; `spectre-kb ask --model <name>` compares models on the same conversation.

## 6. Spoken Answers (Removed)

Answers are shown as text only. Spoken answers were built with Piper, a small local voice, and then removed: none of the voices that ran quickly enough beside a game sounded good enough to use. No text-to-speech engine, voice files or voice settings remain in the build.

## 7. Knowledge Base

SPECTRE must support ingestion of multiple information sources.

### Supported source types

- Wiki websites.
- General websites.
- YouTube videos and transcripts.
- PDF documents.
- Microsoft Word documents.
- Text files.
- Markdown files.
- CSV and spreadsheet data.
- User-provided notes.

### Initial knowledge categories

1. Ghosts and abilities.
2. Evidence and identification.
3. Hunting mechanics.
4. Equipment and tools.
5. Maps and locations.
6. Cursed possessions.
7. Game updates and patch notes.
8. Community testing and experiments.

### Knowledge management requirements

- Preserve original source URLs.
- Store document titles and metadata.
- Track publication and retrieval dates when available.
- Track applicable game versions; the player can pin the version they play, and material from later versions is pushed down.
- Avoid duplicate documents.
- Support updating and removing sources.
- Identify conflicting information.
- Distinguish official information from community theories.

### Retrieval

- Passages are found by vector similarity and keyword search together, combined by reciprocal rank fusion.
- Official sources are weighted slightly up and community ones slightly down.
- Patch notes are pushed down unless the question is about changes; "what changed in the latest update" looks up the newest version's notes directly.
- No more than a few passages come from any one source.

## 8. Trace

Every question leaves a record of how it was handled, so a bad answer can be explained afterwards. The record is written locally and, when the player has agreed to share data, the same record is handed to the evaluation system (section 17).

### Recorded per question

| Stage | What is recorded |
| --- | --- |
| Voice | recording length, number of live passes and their time, time for the final transcript |
| Routing | which path answered (model, evidence table, checklist, note, fresh start) |
| Memory | evidence and notes before and after the message |
| Retrieval | the rewritten search and how long it took; each passage with score, source and which search found it |
| Model | model name, the full prompt, the raw reply, why it stopped, token counts and timings |
| Clean-up | anything changed between the raw reply and the answer shown |
| Errors | anything that failed |

Recordings that never became a question are recorded too, with the reason.

### Storage

One JSON object per line, one file per day:

| System | Folder |
| --- | --- |
| Windows | `%APPDATA%\spectre\traces` |
| macOS | `~/Library/Application Support/spectre/traces` |
| Linux | `~/.local/share/spectre/traces` |

- Traces hold what the player said as text, never audio.
- With sharing on, each trace is also sent to the evaluation system. The local switch below does not stop that; only the sharing switch does.
- Local tracing can be switched off in settings. Files are deleted after a configurable number of days (default 7).
- `spectre-kb trace` prints the most recent questions stage by stage; `--prompt` adds the full prompt.

## 9. Technical Stack

| Component | Technology |
| --- | --- |
| Desktop framework | Tauri 2 |
| Frontend | React |
| Language | TypeScript |
| Backend | Rust (Cargo workspace) |
| Styling | Tailwind CSS |
| Markdown rendering | react-markdown with GitHub-flavoured Markdown |
| Global shortcuts | Tauri Global Shortcut, gated on game focus |
| Speech recognition | whisper.cpp (`base.en`, on the processor; built for a fixed baseline of x86-64 with AVX2, which the processor must have) |
| LLM runtime | Ollama |
| Embeddings | Ollama embedding model (`nomic-embed-text`) |
| Knowledge store | SQLite with stored vectors and FTS5 keyword search |
| Product analytics | PostHog, US cloud: the batch API from Rust in the app, the browser library on the website |
| Evaluation | RocketRide: an ingest webhook, one pipeline per eval, managed SQL and vector stores, a review app |
| Website | Static HTML in `site/`, published to GitHub Pages |

All AI inference and document processing remain local, and audio never leaves the machine. The network is used to download models, to fetch knowledge sources the player adds and, with the player's agreement, to send usage events and question traces.

## 10. Application Architecture

### Workspace

- `crates/spectre-core`: settings, paths, knowledge base, ingestion, answer pipeline, identification, progress memory, speech text, setup, trace, telemetry.
- `crates/spectre-cli` (`spectre-kb`): setup, status, sync, search, ask, trace, telemetry status, and the evidence table from the command line.
- `crates/spectre-watcher`: the lightweight process monitor.
- `src-tauri` (`spectre`): the desktop application.
- `src`: the overlay and settings windows.
- `site`: the landing page, docs page and privacy page.
- The evaluation pipelines and review app live in a separate, private repository (`spectre-evals`), so the grading rubrics and reference answers are not public and the assistant's code cannot reach them.

### Core modules

- **Lifecycle Manager:** Detects game startup and shutdown.
- **Overlay Manager:** Controls the transparent desktop interface.
- **Hotkey Manager:** Handles global keyboard shortcuts and follows game focus.
- **Audio Manager:** Records microphone input.
- **Transcription Manager:** Converts audio into text, live and final.
- **AI Manager:** Communicates with Ollama.
- **Knowledge Manager:** Retrieves relevant documents.
- **Source Manager:** Imports and updates external sources.
- **Progress Manager:** Remembers the investigation.
- **Trace:** Records how each question was handled.
- **Settings Manager:** Stores application preferences.
- **Telemetry:** Gated on consent. Queues usage events and trace envelopes on disk and sends them in the background; a failure never reaches the player or slows an answer.

Modules should remain independent and communicate through well-defined interfaces.

### Data folder

Everything SPECTRE keeps lives in one per-user folder (`%APPDATA%\spectre` on Windows): `settings.json`, `kb/`, `models/`, `progress/`, `traces/`, `install-id` (the random install id, kept apart from settings) and `outbox.sqlite` (events and traces waiting to be sent).

## 11. Settings

Changes take effect when saved, without a restart.

- **Hotkeys:** recording key, chat-log key, recording mode.
- **Voice input:** microphone, language, speech model, transcription threads (default 8), maximum recording length.
- **Overlay:** size, seconds on screen, exchanges remembered.
- **AI:** Ollama address, chat model, embedding model, passages per answer, game version.
- **Trace:** on/off, days kept, folder location.
- **Appearance:** dark (default) or light theme, for the settings window and the overlay.
- **Privacy:** the sharing switch, the install id with a copy button, and a link to the privacy page. The consent question is shown before anything else until it is answered, including on installs upgraded from a version that did not ask.
- **Knowledge:** add, sync and remove sources.
- **Setup:** starts by itself when anything is missing. Downloads SPECTRE's own copy of Ollama when the computer has none, the Ollama models and the speech model, imports the default sources, and after the first successful run sets SPECTRE to start with the game. The installer needs nothing installed beforehand.
  - The Ollama download is a pinned release, checked against its pinned size and SHA-256 before it is unpacked or run. An interrupted download resumes from where it stopped.
  - The Ollama that SPECTRE starts ends with SPECTRE, however SPECTRE ends. An Ollama that was already running is left alone.

## 12. Acceptance Criteria

Implemented. Items marked † are covered by automated tests or command-line checks but have not been confirmed on screen or by ear by the developer.

- [x] Application is named SPECTRE.
- [x] Application launches when Phasmophobia starts.
- [x] Application exits when Phasmophobia closes.
- [x] Overlay appears in the top-right corner.
- [x] Overlay remains above the game.
- [x] Global hotkey activates voice recording, only while the game is focused. †
- [x] Microphone audio is transcribed locally.
- [x] A running transcript appears in the recording bubble while speaking. †
- [x] Questions are processed through Ollama.
- [x] Answers appear in chat bubbles, formatted as Markdown.
- [x] Newest exchanges appear at the top; previous ones move downward.
- [x] New exchanges fade in.
- [x] Exchanges leaving the model's memory fade out. †
- [x] The overlay fades after a few seconds and returns with the chat-log key. †
- [x] Evidence, checklist and "has anything changed" memory work across questions.
- [x] Source references are available.
- [x] Every question is traced locally.
- [x] No microphone recording occurs without activation.
- [x] No full assistant process remains active after game exit.
- [x] Nothing is sent before the player agrees; "Don't share" leaves the app fully working. †
- [x] Switching sharing off stops sending and discards the unsent queue. †
- [x] Usage events and question traces survive being offline and are sent later. †
- [x] The overlay and settings window follow the chosen theme. †
- [ ] Traces arrive in the evaluation system (waiting on the RocketRide deployment and keys).
- [ ] Events confirmed in PostHog from a real install.

## 13. Changes From the Original Specification

| Original | Now | Why |
| --- | --- | --- |
| Answer questions from the knowledge base | Coach: answer, then guide the next step, as a conversation | Reciting facts around the question was not helpful |
| Text answers only | Unchanged: text only | Spoken answers (Piper) were added on request, then removed because the voices did not sound good enough |
| Previous messages remain visible | Overlay fades after a few seconds; a hotkey brings the log back | Keeps the screen clear during play |
| Fixed message list | List mirrors the model's memory, with older exchanges fading | Shows what is still in context |
| Transcribe after recording ends | Live transcript while speaking, then a final pass | Requested |
| Global hotkey works while the game is focused | Works only while the game is focused | Keys must type normally on the desktop |
| Vector database: Qdrant or ChromaDB | SQLite with vectors and FTS5 | No separate service to run; keyword search matters for game terms |
| Push-to-talk versus toggle to be determined | Configurable; push-to-talk by default | |
| No memory | Conversation memory and investigation memory | Follow-ups and checklists need it |
| No diagnostics | Local trace of every question | Bad answers could not be explained without it |
| Runs entirely locally; nothing leaves the machine | Models and audio stay local; with consent, question traces and usage events are sent | The project is an experiment that improves the assistant from real use, which needs the data |
| Trace is local only | Trace is local and, with consent, handed to a separate evaluation system | Answers are graded where the assistant cannot see the grading |
| No user identity | A random install id, with machine details as properties | Tells installs apart without an account and without fingerprinting hardware |
| Mint and near-black theme, ghost glyph | Dark grey, lime and purple, with an eggshell light theme and a new icon | Restyle, 2026-12-30 |
| Landing page only | Landing page, docs page and privacy page | The README was the only documentation; the privacy page is needed for consent |
| — | Personality and banter were tried and removed | The model teased unhelpfully and invented facts |
| — | A separate bubble for the player's words was tried and reverted | The single bubble read better |

## 14. Known Limitations and Open Items

- **Live transcript lag.** On the processor, with a game running, words trail speech by roughly a second. Truly instant text needs the speech model on the graphics card (a Vulkan or CUDA build of whisper.cpp); not yet done.
- **Slow final transcript.** One recording took 23 seconds to transcribe a minute after the game launched; the cause is not known. The trace now records live-pass timing to help find it.
- **Default model quality.** `gemma4:e4b` is untested in a live game; `gemma3:4b` before it was weak at coaching. See section 5.
- **No interrupting.** A new recording cannot start while an answer is still being written, unless the answer is stuck (section 4).
- **Platforms.** Built and run on Windows only. Focus detection is Windows-specific. The processor must support AVX2.
- **Evaluation not deployed.** The pipelines and review app are written but have never run on a RocketRide engine. Version 0.2.0 was built without the evaluation URL and key, so it sends to PostHog only.
- **Unseen in the running app.** The restyle, the consent screen and the Privacy tab pass their automated checks but have not been confirmed on screen.
- **Key in the binary.** The evaluation key ships inside the app and can be extracted; RocketRide has no rate limit per key. A relay in front of the webhook is planned.
- **Shared team database.** Evaluation tables share the team's database with everything else in it, separated only by a `spectre_eval_` prefix. A dedicated team or organisation is planned.
- **Consent prompt on upgrade.** An upgraded install opens the settings window at game start to ask the consent question once, which can pull the player out of a fullscreen game.
- **Privacy page.** Three facts are still to be filled in: whether IP addresses are stored, how long data is kept, and how fast a deletion request is handled.
- **Website analytics unconfirmed.** The consent banner and events were tested locally, not yet against live PostHog.

## 15. Development Principles

1. **Local AI:** Do not require cloud AI services to answer. Speech recognition, search and the language model run on the player's machine.
2. **Modular:** Keep individual systems independently maintainable.
3. **Extensible:** Support additional games in the future.
4. **Lightweight:** Minimize performance impact while gaming.
5. **Non-intrusive:** Never interfere with normal game input.
6. **Accurate:** Ground game-specific answers in retrieved sources.
7. **Version-aware:** Account for game updates and changed mechanics.
8. **Honest about data:** Audio never leaves the machine. Nothing else is sent before the player agrees, what is sent is listed in plain words, and sharing can be switched off at any time.
9. **Explainable:** Every answer can be traced back through what was heard, searched and sent to the model.
10. **Measured from day one:** Capture every interaction from the first release, with the app version, model, prompt version and knowledge base version attached, so any change can be judged against what came before.
11. **Separate grader:** The assistant hands its trace over and receives nothing back. Grading, reference answers and human review live in another environment that the assistant cannot read.

**Primary development objective:** Build a reliable voice-activated desktop gaming coach that guides the player through what they are doing, using a locally maintained knowledge base, without requiring them to leave their game, and improve it continuously from graded, real use.

## 16. Data Sharing and Analytics

### Consent

- The app asks once, on first run, before anything is sent. The screen lists what is sent, what is never sent, where it goes and why, with two equal buttons: "Share and continue" and "Don't share".
- The answer is stored as `share_usage` in settings (unset means not asked yet). It can be changed on the Privacy tab.
- The website asks separately, in a banner, and loads its analytics only after "Allow".

### Identity

- Each install has a random UUID, created once and stored in `install-id`. It is not derived from hardware. Uninstalling leaves it in place; deleting the data folder creates a new one.
- Machine details travel as properties: operating system and version, processor and core count, memory, graphics adapter names (Windows), screen size and overlay window size, app version.
- No account, name or email is collected.

### What the app sends

- **Usage events, to PostHog:** `app_started`, `app_stopped`, `setup_step`, `setup_finished`, `question_asked`, `answer_shown`, `answer_failed`, `recording_dropped`, `chat_log_opened`, `settings_changed` (which keys, not values), `source_added` (kind and authority, not the address), `consent_changed`.
- **Model calls, to PostHog:** one `$ai_trace` and, when the model was called, one `$ai_generation` per question, with the prompt, the reply, token counts and latency.
- **Question traces, to the evaluation system:** see section 17.
- **Never:** audio.

### Delivery

- Everything is first written to `outbox.sqlite`, then sent in the background. The queue is capped at 10,000 items or 25 MB for each service (20,000 items or 50 MB in total), dropping that service's oldest.
- An unreachable service leaves items queued, with a back-off from 30 seconds to 30 minutes. An item the service refuses is dropped after 8 refusals.
- Switching sharing off empties the queue at once.
- Keys are read at build time from the release workflow's secrets: `SPECTRE_POSTHOG_KEY`, `SPECTRE_POSTHOG_HOST`, `SPECTRE_EVAL_URL`, `SPECTRE_EVAL_KEY`, `SPECTRE_EVAL_CONTENT_TYPE`. A build without a key has that service switched off. The `spectre-kb` command sends nothing; `spectre-kb telemetry status` reports consent, the install id, which services this build has, and the queue depth.

### What the website collects

- PostHog (US cloud), after the visitor allows it: page views, clicks, heatmaps and session replay.
- Custom events: `download_clicked` (with where on the page), `section_viewed`, `section_time` (seconds per section), `faq_opened`, `theme_changed`, `docs_link_clicked`.
- A click is not a finished download; real download counts come from the GitHub release asset counters.

## 17. Evaluation

Answers are graded in a separate environment hosted on RocketRide. The assistant only hands the trace over; it never receives a grade and holds no credential that can read one.

### The hand-off

One JSON envelope per question (and per recording that never became a question), posted to the ingest webhook with a bearer key scoped to that one address:

- `schema` (1), `trace_id` (a new UUID per question, also the PostHog `$ai_trace_id`, so the two systems can be joined), `install_id`, `sent_at`
- `app_version`, `game`, `chat_model`, `embed_model`, `speech_model`
- `prompt_version` (first 12 hex characters of the SHA-256 of the system prompt template), `kb_version` (a hash over every source's address and content hash)
- `machine` (as in section 16)
- `trace` (the full record from section 8)

### Pipelines

- **Ingest:** stores the body untouched in an inbox table. It exposes no tools and no raw SQL, because the key that reaches it ships inside the app.
- **Store:** used only by the reviewer's session and the driver script; validates inbox items, inserts them into `spectre_eval_traces` once per `trace_id`, and sets rejects aside.
- **One pipeline per eval,** each isolated so it can change without touching the others: retrieval relevance, groundedness, answer quality, refusal (saying so when nothing covers the question), and reference match (against a human-approved answer for the nearest known question). Performance (latency, tokens, transcription time against thresholds) is computed in SQL without a model.
- Grades record the eval's name and version, a score from 0 to 1, a verdict, the rationale and the judge model.
- Grading is started from the review app or by the driver script on a schedule; RocketRide cannot schedule these pipelines itself.

### Data

- Managed SQL for traces, grades, human reviews and reference answers, all prefixed `spectre_eval_`.
- Managed vector store for embedded questions (clusters, near-duplicates, coverage gaps) and reference lookup.
- The graph database is not used; nothing asked of the data needs it yet.
- Managed databases have no export, so the driver script pages every table out to files on a schedule.

### Human in the loop

The developer reviews traces in the review app: accept or override each grade, add a note, and save a good answer as a reference. Overrides become the reference set, and judge-against-human agreement is tracked per eval so the judges themselves are measured.

### The loop

Every trace carries the app version, model, prompt version and knowledge base version. A change to the assistant is judged by comparing grades before and after it, per eval, and `game` is a field on every record so another game needs no change to the schema.

## 18. Website and Releases

- `site/index.html` (landing page), `site/docs.html` (documentation), `site/privacy.html`, with shared `slime.js` and `analytics.js`. Dark and eggshell-light themes, chosen by a toggle and remembered.
- Published to GitHub Pages by the `Landing page` workflow on every push to `main` that touches `site/`: https://joshuadarron.github.io/spectre/
- The repository is public and MIT licensed.
- A release is a tag `vX.Y.Z` matching the version in `Cargo.toml` (`[workspace.package]`) and `package.json`. The version lives in those two files only: `src-tauri/tauri.conf.json` has none of its own, and `scripts/check-version.ps1` fails if it does. Versions stay below 1.0 while the project is a pre-release experiment. The download button follows the latest release.
- Before anything is built or published, the `Release` workflow runs the CI tests for the tagged commit and the version check. After the build it checks that whisper.cpp was built for the fixed CPU baseline (AVX2, no AVX-512) with `scripts/check-whisper-cpu-baseline.ps1`.

## 19. Next Steps

1. Deploy the evaluation pipelines and review app on RocketRide, mint the ingest key, add `SPECTRE_EVAL_URL` and `SPECTRE_EVAL_KEY` to the release secrets and cut a release that sends traces.
2. Install 0.2.0 and confirm the consent screen, the Privacy tab, both themes, and events arriving in PostHog.
3. Confirm the website banner, heatmaps and session replay against live PostHog.
4. Fill in the three open facts on the privacy page.
5. Calibrate the judges: the pass threshold and rubrics are first guesses with no data behind them.
6. Put a relay in front of the ingest webhook and move the evaluation data to its own team or organisation.
7. Add a second game.
