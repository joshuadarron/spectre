# SPECTRE

Local Gaming AI Assistant — Project Specification

- **Project name:** SPECTRE
- **Application ID:** spectre
- **Initial game integration:** Phasmophobia
- **AI backend:** Ollama
- **Architecture:** Local-first desktop application
- **Status:** Working build; specification revised 2026-12-29 to match it

This revision folds in every decision made while building the first version. Where the build differs from the original specification, the build's behaviour is described and the change is listed in section 13.

## 1. Project Overview

SPECTRE is a voice-activated AI gaming coach that runs locally. The player holds a key and talks; SPECTRE shows what it heard as they speak, and answers in a small overlay.

Its main job is **coaching**: answer the question, then say what to do next. It is a back-and-forth conversation with memory of the current investigation, not a lookup tool that recites facts.

Its initial purpose is to assist players with Phasmophobia by referencing a locally maintained knowledge base containing wiki pages, YouTube videos and transcripts, documents, guides, patch notes, and community research.

Additional games are supported through game profiles (`games/<id>.toml`), each with its own knowledge base.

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
- Dark, gaming-oriented aesthetic.
- Branding: SPECTRE.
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
- Pressing the hotkey while an answer is still being written does nothing until it finishes.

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

Ollama is the local LLM runtime. Defaults: `gemma3:4b` for chat, `nomic-embed-text` for embeddings. Requests use a low temperature and disable out-loud reasoning so the first words arrive quickly.

### Answer pipeline

Every message takes one of two paths.

**Computed replies (no model).** Used where the answer must be complete and exact:

- **Evidence table:** when the player reports or asks about evidence, the ghosts that still fit are looked up from the wiki's own facts, with the next evidence worth checking.
- **Checklist:** "what do we have so far?" returns confirmed, ruled-out and untested evidence, plus anything else noted.
- **Note:** a plain report ("we found the bone") is acknowledged and remembered.
- **Fresh start:** "new contract" and similar clear the investigation's memory.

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

### Model choice

`gemma3:4b` is fast (1 to 4 seconds) but weak at multi-turn coaching: it echoes the player's words, drifts from the question and sometimes gets advice backwards. `qwen3.5:9b` coached correctly in the same tests at 3 to 6.5 seconds with the game closed and 7 to 12 seconds with it running, and needs more graphics memory. The chat model is a setting; `spectre-kb ask --model <name>` compares models on the same conversation.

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

Every question leaves a local record of how it was handled, so a bad answer can be explained afterwards.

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

- Traces hold what the player said as text, never audio, and are never sent anywhere.
- Tracing can be switched off in settings. Files are deleted after a configurable number of days (default 7).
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
| Speech recognition | whisper.cpp (`base.en`, on the processor) |
| LLM runtime | Ollama |
| Embeddings | Ollama embedding model (`nomic-embed-text`) |
| Knowledge store | SQLite with stored vectors and FTS5 keyword search |

All AI inference and document processing remain local. The network is used only to download models and to fetch knowledge sources the player adds.

## 10. Application Architecture

### Workspace

- `crates/spectre-core`: settings, paths, knowledge base, ingestion, answer pipeline, identification, progress memory, speech text, setup, trace.
- `crates/spectre-cli` (`spectre-kb`): setup, status, sync, search, ask, trace, and the evidence table from the command line.
- `crates/spectre-watcher`: the lightweight process monitor.
- `src-tauri` (`spectre`): the desktop application.
- `src`: the overlay and settings windows.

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

Modules should remain independent and communicate through well-defined interfaces.

### Data folder

Everything SPECTRE keeps lives in one per-user folder (`%APPDATA%\spectre` on Windows): `settings.json`, `kb/`, `models/`, `progress/`, `traces/`.

## 11. Settings

Changes take effect when saved, without a restart.

- **Hotkeys:** recording key, chat-log key, recording mode.
- **Voice input:** microphone, language, speech model, transcription threads (default 8), maximum recording length.
- **Overlay:** size, seconds on screen, exchanges remembered.
- **AI:** Ollama address, chat model, embedding model, passages per answer, game version.
- **Trace:** on/off, days kept, folder location.
- **Knowledge:** add, sync and remove sources.
- **Setup:** starts by itself when anything is missing. Downloads SPECTRE's own copy of Ollama when the computer has none, the Ollama models and the speech model, imports the default sources, and after the first successful run sets SPECTRE to start with the game. The installer needs nothing installed beforehand.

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
| — | Personality and banter were tried and removed | The model teased unhelpfully and invented facts |
| — | A separate bubble for the player's words was tried and reverted | The single bubble read better |

## 14. Known Limitations and Open Items

- **Live transcript lag.** On the processor, with a game running, words trail speech by roughly a second. Truly instant text needs the speech model on the graphics card (a Vulkan or CUDA build of whisper.cpp); not yet done.
- **Slow final transcript.** One recording took 23 seconds to transcribe a minute after the game launched; the cause is not known. The trace now records live-pass timing to help find it.
- **Default model quality.** `gemma3:4b` is weak at coaching; see section 5.
- **No interrupting.** A new recording cannot start while an answer is still being written.
- **Platforms.** Built and run on Windows only. Focus detection is Windows-specific.

## 15. Development Principles

1. **Local-first:** Do not require cloud AI services.
2. **Modular:** Keep individual systems independently maintainable.
3. **Extensible:** Support additional games in the future.
4. **Lightweight:** Minimize performance impact while gaming.
5. **Non-intrusive:** Never interfere with normal game input.
6. **Accurate:** Ground game-specific answers in retrieved sources.
7. **Version-aware:** Account for game updates and changed mechanics.
8. **Privacy-conscious:** Keep microphone audio and personal data local.
9. **Explainable:** Every answer can be traced back through what was heard, searched and sent to the model.

**Primary development objective:** Build a reliable voice-activated desktop gaming coach that guides the player through what they are doing, using a locally maintained knowledge base, without requiring them to leave their game.
