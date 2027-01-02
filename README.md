<div align="center">

<a href="https://joshuadarron.github.io/spectre/">
  <img src="assets/banner.png" alt="SPECTRE: ask out loud, get the answer without leaving the game" width="100%">
</a>

<p>
  <strong>SPECTRE is a voice coach for your game. Hold a key, ask out loud, and a sourced answer appears in a small overlay, written by AI that runs on your own PC.</strong>
</p>

<p>
  <a href="https://github.com/joshuadarron/spectre/releases/latest/download/spectre-installer.exe"><img src="https://img.shields.io/badge/Install_for_Windows-b6ff3c?style=for-the-badge&logo=windows11&logoColor=14180a&labelColor=b6ff3c" alt="Install SPECTRE for Windows"></a>&nbsp;
  <a href="https://joshuadarron.github.io/spectre/"><img src="https://img.shields.io/badge/Landing_page-8b5cf6?style=for-the-badge" alt="SPECTRE landing page"></a>
</p>

<p>
  <a href="https://joshuadarron.github.io/spectre/">Home</a> |
  <a href="https://joshuadarron.github.io/spectre/docs.html">Documentation</a> |
  <a href="https://github.com/joshuadarron/spectre/releases/latest">Latest release</a> |
  <a href="https://joshuadarron.github.io/spectre/privacy.html">Privacy</a> |
  <a href="SPECTRE_SPEC.md">Specification</a>
</p>

<p>
  <a href="https://github.com/joshuadarron/spectre/actions/workflows/ci.yml"><img src="https://github.com/joshuadarron/spectre/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/joshuadarron/spectre/releases/latest"><img src="https://img.shields.io/github/v/release/joshuadarron/spectre?label=Release&color=8b5cf6" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-b6ff3c" alt="MIT License"></a>
  <img src="https://img.shields.io/badge/Platform-Windows_10_and_11-26262f" alt="Windows 10 and 11">
</p>

<p>
  <img src="https://img.shields.io/badge/Tauri_2-24C8D8?logo=tauri&logoColor=white" alt="Tauri 2">
  <img src="https://img.shields.io/badge/Rust-000000?logo=rust&logoColor=white" alt="Rust">
  <img src="https://img.shields.io/badge/React_19-20232A?logo=react&logoColor=61DAFB" alt="React 19">
  <img src="https://img.shields.io/badge/TypeScript-3178C6?logo=typescript&logoColor=white" alt="TypeScript">
  <img src="https://img.shields.io/badge/Tailwind_CSS_4-06B6D4?logo=tailwindcss&logoColor=white" alt="Tailwind CSS 4">
  <img src="https://img.shields.io/badge/Vite-646CFF?logo=vite&logoColor=white" alt="Vite">
  <img src="https://img.shields.io/badge/Ollama-000000?logo=ollama&logoColor=white" alt="Ollama">
  <img src="https://img.shields.io/badge/whisper.cpp-412991" alt="whisper.cpp">
  <img src="https://img.shields.io/badge/SQLite_+_FTS5-003B57?logo=sqlite&logoColor=white" alt="SQLite with FTS5">
  <img src="https://img.shields.io/badge/PostHog-1D4AFF?logo=posthog&logoColor=white" alt="PostHog">
  <img src="https://img.shields.io/badge/RocketRide_evals-5f2167" alt="RocketRide evals">
</p>

<p>
  <a href="https://joshuadarron.github.io/spectre/"><img src="assets/overlay-dark.png" alt="The SPECTRE overlay in its dark theme: status pill, an answer being written, an answer with sources, an older answer, an error and the listening pill" width="49%"></a>
  <a href="https://joshuadarron.github.io/spectre/"><img src="assets/overlay-light.png" alt="The same overlay in its light theme" width="49%"></a>
</p>

<p><em>The overlay as it sits in the corner of the game, in the dark and light themes. Illustration from the landing page.</em></p>

</div>

## What it is

A voice-activated gaming assistant whose speech recognition, search and
language model run on your computer. Hold a key, ask a question out loud, and
the answer appears in a small overlay in the top-right corner of the screen,
written from a local knowledge base and citing its sources. The first supported
game is Phasmophobia.

SPECTRE is also an experiment in building a game coaching assistant from real
use. Your voice recordings stay on your computer. If you agree on the first-run
screen, the app sends your questions, the answers and usage data to help
improve the assistant, and you can switch that off in settings. No account and
no subscription. See [Privacy](#privacy).

The full specification is in [SPECTRE_SPEC.md](SPECTRE_SPEC.md).

## Download

The installer for Windows is on the [landing page](https://joshuadarron.github.io/spectre/)
and under [Releases](https://github.com/joshuadarron/spectre/releases/latest). Nothing else
needs installing: run `spectre-installer.exe` and SPECTRE opens and sets itself up. If the
computer has no [Ollama](https://ollama.com), setup downloads its own copy into
`%APPDATA%\spectre\ollama` and runs it only while SPECTRE is running: that copy ends
when SPECTRE does, however SPECTRE ends. The download is checked against a pinned
SHA-256 before it is unpacked, and an interrupted download carries on from where it
stopped. The first setup downloads about 9 GB. When it finishes, SPECTRE is set to
start with the game. That choice is saved in the settings and put back each time
SPECTRE starts, so an update does not undo it.

## How it works

```
spectre-watcher ──starts/stops──▶ spectre (overlay app) ◀── spectre-kb (CLI)
   tiny, always on                  only while the game runs    manage sources any time
                                          │
        hotkey ▶ microphone ▶ whisper.cpp ▶ retrieve ▶ Ollama ▶ overlay bubble
```

- **`spectre-watcher`** is the only part that runs when no game is open. It
  polls the process list every two seconds, starts the assistant when
  `Phasmophobia.exe` appears, and makes sure it is gone once the game is. It
  has no window, loads no models and never touches the microphone.
- **`spectre`** is the assistant: a transparent, always-on-top, click-through
  overlay plus a tray icon. It also watches the game and exits by itself when
  the game closes or crashes, unloading its models from Ollama on the way out.
- **`spectre-kb`** manages a game's knowledge base from the command line, so
  sources can be added and tested without launching the game.

Everything they share lives in `crates/spectre-core`.

| Spec module | Where |
| --- | --- |
| Lifecycle Manager | `crates/spectre-watcher`, `src-tauri/src/lifecycle.rs`, `spectre-core::process` |
| Overlay Manager | `src-tauri/src/overlay.rs`, `src/overlay/` |
| Hotkey Manager | `src-tauri/src/hotkey.rs` |
| Audio Manager | `src-tauri/src/audio.rs` |
| Transcription Manager | `src-tauri/src/transcribe.rs` |
| AI Manager | `spectre-core::ollama`, `spectre-core::answer` |
| Knowledge Manager | `spectre-core::kb`, `spectre-core::identify` |
| Source Manager | `spectre-core::ingest` |
| Settings Manager | `spectre-core::settings`, `src/settings/` |

## Requirements

- Windows 10 or 11, 64-bit
- A processor with AVX2. The bundled speech recognition is built for it and does
  not run without it.
- To build: Rust, Node.js with pnpm, the Visual Studio C++ build tools, CMake,
  and libclang (see below)

## Building

```powershell
pnpm install
./scripts/fetch-libclang.ps1   # once; skip if LLVM is installed and LIBCLANG_PATH is set
cargo build --release -p spectre-cli -p spectre-watcher
pnpm tauri build --no-bundle   # builds target/release/spectre.exe
```

`pnpm bundle` builds an installer that includes all three programs.

The whisper.cpp binding generates its bindings at build time, which needs
libclang. `fetch-libclang.ps1` downloads that one library into `.tools/`
(it needs Python and no administrator rights).

## Releasing

1. Set the new version in `Cargo.toml` (`[workspace.package]`) and `package.json`, and
   commit. It lives in those two files only: Tauri reads it from `Cargo.toml`, and
   `./scripts/check-version.ps1` fails if the Tauri configuration file states one too.
2. Tag it and push the tag: `git tag v0.2.0 && git push origin v0.2.0`.

The `Release` workflow first runs the same tests as CI and checks that the tag matches
the version (`scripts/check-version.ps1`). Only then does it build the installer on a
Windows runner, check that whisper.cpp was built for the fixed CPU baseline (AVX2, no
AVX-512, `scripts/check-whisper-cpu-baseline.ps1`) and publish it as a GitHub
release with a checksum. The landing page (`site/`, published to GitHub Pages by the
`Landing page` workflow) links to the latest release, so it needs no change. Running the
`Release` workflow by hand builds an installer without publishing it.

The build reads its analytics and evaluation keys from repository secrets:
`SPECTRE_POSTHOG_KEY`, `SPECTRE_EVAL_URL` and `SPECTRE_EVAL_KEY` (optional:
`SPECTRE_POSTHOG_HOST`, `SPECTRE_EVAL_CONTENT_TYPE`). A build without one of them
has that service switched off. Versions stay below 1.0 while the project is a
pre-release experiment.

## First run

```powershell
./target/release/spectre-kb setup
```

This downloads the language model (`gemma4:e4b`) and embedding model
(`nomic-embed-text`) through Ollama, downloads the whisper speech model, and
imports the Phasmophobia wiki and the developer's Steam announcements. It is a
few gigabytes the first time. `spectre-kb status` shows what is in place.

Then open settings and tick **Start the watcher when I sign in**:

```powershell
./target/release/spectre --settings
```

From then on SPECTRE appears when Phasmophobia starts and leaves when it exits.

## Using it

- **Hold F9** and ask a question; release to send. (Toggle mode, where you
  press once and it stops when you stop talking, is in settings.)
- **F10** hides or shows the overlay.
- Pressing the talk key while an answer is being written normally does nothing.
  If the answer has shown nothing for 30 seconds, or has stopped part way for 8
  seconds, a new press gives it up and records your next question.
- A model reply that stalls is ended for you: after 60 seconds with nothing
  new, or 120 seconds in all, SPECTRE says the model took too long.
- The tray icon opens settings or quits SPECTRE for the rest of the game
  session.

The newest answer is at the top and earlier ones move down. Each answer lists
the sources it cited, marked official, wiki, community or your own note.

The game must run in **borderless or windowed** mode. Windows does not let any
window draw over an exclusive-fullscreen game.

## The knowledge base

```powershell
spectre-kb sync                                  # refresh the wiki and patch notes
spectre-kb add https://example.com/guide --authority community
spectre-kb add https://www.youtube.com/watch?v=... --category community
spectre-kb add notes.pdf --game-version 0.13.0
spectre-kb add transcript.txt --url https://www.youtube.com/watch?v=...
spectre-kb note "Our group never enters before the setup timer ends."
spectre-kb list deogen
spectre-kb update 12
spectre-kb remove 12
spectre-kb ask "what does the deogen do"         # the same pipeline as the overlay
spectre-kb search "revenant speed"               # retrieval only, no model
spectre-kb table                                 # the ghost/evidence table
spectre-kb add https://www.youtube.com/watch?v=... --notes --claude
spectre-kb calls                                 # what was sent to Claude, and the cost
spectre-kb held                                  # notes that were not stored, and why
spectre-kb check-test --claude                   # how often the check stops a wrong note
```

Supported sources: MediaWiki and Fandom wikis (whole site, through the API),
web pages, YouTube captions, PDF, Word (`.docx`), Markdown, text, CSV/TSV,
spreadsheets (`.xlsx`, `.xls`, `.ods`), and typed notes. The same operations
are in the settings window under **Knowledge**.

Each source keeps its original address, title, authority, category, game
version, publication date (for wikis, the last edit) and retrieval date. The
same content is never stored twice, and syncing a wiki only re-reads pages
whose revision changed and removes pages that were deleted.

### Notes from videos and threads

A video transcript or a forum thread is mostly talk. `add --notes` keeps the
advice and facts in it as short notes, and nothing of the original but its
address.

- `spectre-kb add <address> --notes --claude` has Claude write the notes and
  then checks every one. Checks in code come first (a known topic, no copied
  wording, no game name the wiki does not have, nothing written as an
  instruction). Each note that passes is then set against the wiki pages of
  the names it mentions and the closest other passages from the wiki and the
  developer's patch notes. Only a note those passages back up, or advice
  they say nothing on, is stored. A note they contradict, one whose pages
  could not be read, and one the check gave no answer on are all held.
- **`--claude` sends the source's title and text to Anthropic, and the wiki
  and patch note passages each note is checked against. It sends nothing
  about the player:**
  no questions, no settings, no install id. The address must be a web
  address, so a file on your computer is never sent. A video's channel name
  is left off the title before it is sent. It needs `ant auth login` or
  `ANTHROPIC_API_KEY`.
- Without `--claude` a local Ollama model writes the notes. They are not
  checked against the wiki, so they cannot be stored: the command only runs
  with `--dry-run`, which shows the notes and the ones the checks in code
  held.
- `--dry-run` with `--claude` does everything but store the notes.
- Every call to Claude is estimated before it is sent and refused if it
  would pass a limit: `--limit-call`, `--limit-source` and `--limit-run`, in
  tokens. A call that was already answered is not sent again, so adding the
  same unchanged source twice costs nothing the second time. `--run <name>`
  names the run in the call log; otherwise it is the time the run started.
- `spectre-kb calls [--run <name>]` shows the call log: for each source and
  in total, how many calls were sent, answered from an earlier reply, refused
  by a limit or declined, the tokens in and out, the retries and the cost.
  The cost uses `--in-price` and `--out-price`, in dollars for a million
  tokens. The defaults (4 and 20) are the list price of the default model
  when this was written, so check them.
- `spectre-kb held [<address>]` shows the notes that were not stored, newest
  first: which stage held each, its state, the reason, and the wiki passages
  that were read.
- `spectre-kb check-test --claude` (or `--model <an Ollama model>`) measures
  the check. It takes the notes already stored, makes wrong versions of them
  in code (another ghost's name, a different number, the claim turned round)
  and puts both through the check with that judge. It prints how many wrong
  notes were stopped, by kind, how many stored notes were stopped that
  should not have been, and the wrong notes that got through. A swapped name
  can still be true, so those are scored apart and worth reading by hand.
  Nothing is stored. `--limit N` uses only the first N notes. With `--claude`
  the stored notes and the wiki and patch note passages they are checked
  against are sent to Anthropic. Notes taken from your own files, or filed
  under your own authority, are left out of what is sent, and the command
  says how many sources it left out. With `--model` nothing leaves your
  computer.

The call log and the decisions are kept in `pipeline.sqlite`, in the data
folder. It holds the text Claude returned for each call, every held note
with its reason, and the history of calls and what they cost. You can delete
it at any time. You then lose the list of held notes and the call history,
and calls already answered are sent again.

### How answers stay grounded

- Retrieval is hybrid: embedding similarity and keyword search (SQLite FTS5),
  fused, with at most three passages per source.
- The model is told to answer only from the numbered passages, cite them, and
  say that it has no source for it otherwise.
- Every passage is labelled with its authority and game version. The model is
  told to prefer official over wiki over community and newer over older, and
  to say so when sources disagree.
- Old patch notes are pushed down for ordinary questions (they describe the
  game as it was) and pulled up, newest first, for questions about changes.
  "What changed in the latest update" looks up the newest official notes by
  date directly.
- **Ghost identification is a table lookup, not generated text.** "EMF 5 and
  freezing but no orbs, what could it be?" is answered from an evidence table
  read out of each ghost's wiki infobox during import, so the shortlist is
  complete and follows the wiki when it is updated.

### Vector store

The spec recommends Qdrant or ChromaDB. SPECTRE stores vectors in the same
SQLite file as the text and scans them directly. Both recommended options are
separate server processes, which conflicts with running nothing when the game
is closed, and a game's knowledge base is a few thousand passages: a full scan
takes milliseconds. All vector access is behind `Store::vector_ranking`, so a
server-backed index can be swapped in if a knowledge base ever outgrows this.

## Adding a game

Add a profile next to `games/phasmophobia.toml` (or in
`%APPDATA%\spectre\games\` to add one without rebuilding). A profile names the
game's process, its knowledge categories, its default sources and, optionally,
how to read an identification table from its wiki. Each game gets its own
knowledge base file.

## Chat log and memory

- **Chat log.** The overlay shows itself while you talk and while an answer arrives, then fades
  after a few seconds. The hide-overlay hotkey (F10) brings the log back and keeps it up until
  pressed again.
- **Memory.** Evidence you report ("we got freezing temps", "no orbs") is kept for the
  investigation, along with other things you say you got done. "What do we have so far?" gives a
  checklist, and "what should I test next?" the next evidence to check. It is saved in
  `%APPDATA%\spectre\progress`, so it survives a restart; after a break SPECTRE asks whether it
  still stands. It is forgotten after six hours.
  - Evidence is noted only from a plain report. A question ("could it be a demon with
    freezing?") is answered and never changes what is noted.
  - Every change is announced at the start of the reply: "Noted: Freezing Temperatures.",
    "Ruled out: Spirit Box."
  - If SPECTRE hears an evidence name but not whether you found it, it asks a short
    question and notes nothing until you answer.
  - "Undo" or "scratch that" takes back the last change, a cleared memory included.
  - A new investigation starts only when you say so plainly ("new contract", "we're
    starting over"). The same words inside a question or a longer remark clear nothing.

## Trace

Every question leaves a record of how it was handled: what was heard and how
long transcribing took, which path answered (the model, or a computed reply
such as the evidence table), the notes before and after, the search the
model wrote and each passage it found, the full prompt, the model's raw
reply with why it stopped and its token counts and timings, anything tidied
afterwards, and any error. Recordings that never
became a question are recorded too, with the reason.

```
spectre-kb trace            # the last three questions, stage by stage
spectre-kb trace -n 10 --prompt
```

The files are one JSON object per line, one file per day:

| System  | Folder                                            |
|---------|---------------------------------------------------|
| Windows | `%APPDATA%\spectre\traces`                        |
| macOS   | `~/Library/Application Support/spectre/traces`    |
| Linux   | `~/.local/share/spectre/traces`                   |

They hold what you said as text, never audio. If you agreed to share data,
the same record of each question is also sent to the evaluation system (see
[Privacy](#privacy)). Settings, AI tab, switches local tracing off and sets how many
days are kept (seven by default). That switch does not stop sharing; the
sharing switch on the Privacy tab does.

## Privacy

- The microphone is opened when you press the talk key and closed when the
  recording ends. No other code path opens an input device.
- Audio is transcribed in-process by whisper.cpp, never written to disk and
  never sent anywhere.
- Speech recognition, search and the language model run on your computer.
  Questions are answered by Ollama on `127.0.0.1`, not by a cloud model.
- The network is used to download models, to fetch the sources you choose to
  import and, if you agreed, to send the data described below. The
  `spectre-kb` tool also sends text to Anthropic when you run it with
  `--claude`, and only then (see
  [Notes from videos and threads](#notes-from-videos-and-threads)).

### What is sent, with your agreement

SPECTRE asks on first run whether it may share data. Nothing below is sent
before you agree. If you do, the app sends:

- **The full record of each question:** the text of what you said, the search
  it ran, the passages found, the prompt, the model's answer, timings, token
  counts and errors.
- **Usage events:** app start and stop, setup steps, settings changes and
  sources added.
- **Machine details:** a random install id, operating system, processor,
  graphics card, memory, screen and window size, and app version.

Usage events go to PostHog (US cloud). Question records go to an evaluation
system hosted on RocketRide, where answers are graded by automated judges and
reviewed by the developer. No account, name or email is collected.

Switch sharing off in settings at any time. The
[privacy page](https://joshuadarron.github.io/spectre/privacy.html) has the
details, including what the website collects and how to ask for your data to
be deleted.

Data lives in `%APPDATA%\spectre`: `settings.json`, `kb\<game>.sqlite`,
`models\`, `install-id` (your random install id), `outbox.sqlite` (anything
waiting to be sent) and, if you used `spectre-kb add --notes --claude`,
`pipeline.sqlite` (the calls made to Claude and their replies). The queue holds at most 10,000 items or 25 MB for each of the
two services (20,000 items or 50 MB in all) and drops the oldest beyond
that. `spectre-kb telemetry status` shows whether sharing is on,
your install id and how much is queued.

## Development

```powershell
cargo test                      # Rust unit tests
pnpm test                       # frontend unit tests
pnpm typecheck
$env:SPECTRE_NO_GAME_CHECK = "1"; pnpm tauri dev   # run the overlay without the game
```

`SPECTRE_DATA_DIR` points SPECTRE at a different data folder, which keeps
experiments away from your real knowledge base.
