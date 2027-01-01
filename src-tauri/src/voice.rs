//! The voice pipeline: hotkey → record → transcribe → answer → overlay.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use spectre_core::answer::{Answer, Shown};
use spectre_core::settings::RecordingMode;
use spectre_core::telemetry;
use spectre_core::trace::{self, Heard, Trace};
use tauri::{AppHandle, Manager};
use tokio::sync::Notify;

use crate::audio::{self, Recorder, WHISPER_RATE};
use crate::overlay::{self, Activity, Level, OverlayEvent};
use crate::state::{AppState, Phase};
use crate::transcribe::Request;

/// Recordings shorter than this are treated as an accidental key press.
const MIN_RECORDING: Duration = Duration::from_millis(400);
/// Recordings quieter than this (RMS) hold no speech. Checking before
/// transcription matters: whisper invents words when given silence.
const SILENT_RMS: f32 = 0.003;
/// Pause between passes of the running transcript: just long enough for
/// new audio to have arrived.
const LIVE_PAUSE: Duration = Duration::from_millis(40);
/// The running transcript starts as soon as there is this much audio.
const LIVE_MIN: Duration = Duration::from_millis(250);
/// Once the audio not yet settled runs longer than this, its start is
/// settled: transcribed one last time and not listened to again. A pass
/// takes time in proportion to the audio it is given, so without this the
/// transcript falls further behind the longer the player talks.
const LIVE_WINDOW: usize = 5 * WHISPER_RATE as usize;
/// Where the settled part may end: not so early that little is gained, and
/// not within the last second, which may still be mid-word.
const CUT_FROM: usize = 2 * WHISPER_RATE as usize;
const CUT_BEFORE_END: usize = WHISPER_RATE as usize;
/// Length of the stretches compared to find the quietest.
const CUT_BLOCK: usize = WHISPER_RATE as usize / 5;

/// The best place to split audio in two: the middle of its quietest
/// stretch, which is most likely a gap between words.
fn quiet_cut(window: &[f32]) -> Option<usize> {
    let end = window.len().checked_sub(CUT_BEFORE_END)?;
    (CUT_FROM..end.saturating_sub(CUT_BLOCK))
        .step_by(CUT_BLOCK / 2)
        .min_by(|a, b| {
            audio::rms(&window[*a..*a + CUT_BLOCK])
                .total_cmp(&audio::rms(&window[*b..*b + CUT_BLOCK]))
        })
        .map(|start| start + CUT_BLOCK / 2)
}

/// An answer that has shown its first words and then nothing new for this
/// long counts as stuck: a new press of the talk key then gives it up and
/// records the next question.
const STUCK_AFTER: Duration = Duration::from_secs(8);
/// The same, for an answer that has shown nothing yet. Much longer: search,
/// embedding and a cold model load all pass in silence before the first
/// word, and an accidental tap must not drop an answer that is only slow.
const STUCK_BEFORE_FIRST_WORD: Duration = Duration::from_secs(30);
/// What the bubble of an answer given up that way says.
const GAVE_UP: &str = "Stopped waiting for that answer.";

/// The question that holds the pipeline while the phase is `Busy`.
struct InFlight {
    id: u64,
    /// When its answer last showed something new. None until answering
    /// starts: transcription is short and cannot be given up part-way.
    quiet_since: Option<Instant>,
    /// Whether the answer has shown anything yet.
    has_shown: bool,
    cancel: Arc<Notify>,
}

type Slot = Mutex<Option<InFlight>>;

/// Kept here, not in `AppState`: only this module reads or writes it.
static IN_FLIGHT: Slot = Mutex::new(None);
/// Whether the talk key is down, to tell a new press from auto-repeat.
static KEY_DOWN: AtomicBool = AtomicBool::new(false);

fn lock(slot: &Slot) -> std::sync::MutexGuard<'_, Option<InFlight>> {
    slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Owns the pipeline for one question, from the end of its recording until
/// it is answered. Dropping it hands the pipeline back, so no early return,
/// error or panic on the way can leave the phase `Busy`.
struct Owner {
    id: u64,
    slot: &'static Slot,
    cancel: Arc<Notify>,
    restore: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl Owner {
    /// Call once the phase is `Busy` for the question `id`.
    fn claim(app: &AppHandle, id: u64) -> Self {
        let app = app.clone();
        Self::new(&IN_FLIGHT, id, move || {
            let state = app.state::<AppState>();
            let mut phase = state.phase();
            if matches!(*phase, Phase::Busy) {
                *phase = Phase::Idle;
            }
            drop(phase);
            overlay::send(
                &app,
                OverlayEvent::Status {
                    activity: Activity::Idle,
                },
            );
        })
    }

    fn new(slot: &'static Slot, id: u64, restore: impl FnOnce() + Send + Sync + 'static) -> Self {
        let cancel = Arc::new(Notify::new());
        *lock(slot) = Some(InFlight {
            id,
            quiet_since: None,
            has_shown: false,
            cancel: cancel.clone(),
        });
        Self {
            id,
            slot,
            cancel,
            restore: Some(Box::new(restore)),
        }
    }

    /// Notes that answering has just begun, with nothing shown yet.
    fn begin(&self) {
        if let Some(current) = lock(self.slot).as_mut().filter(|it| it.id == self.id) {
            current.quiet_since = Some(Instant::now());
            current.has_shown = false;
        }
    }

    /// Notes what the answerer has just put on screen. A notice about what
    /// was noted comes before the search and the model have even started,
    /// so it is not the answer's first word: counted as that, a cold start
    /// would be given up after `STUCK_AFTER` of the silence that follows.
    fn shown(&self, shown: Shown<'_>) {
        if matches!(shown, Shown::Text(_)) {
            self.progress();
        }
    }

    /// Notes that the answer has just shown something new.
    fn progress(&self) {
        if let Some(current) = lock(self.slot).as_mut().filter(|it| it.id == self.id) {
            current.quiet_since = Some(Instant::now());
            current.has_shown = true;
        }
    }

    /// Completes when the player gives this question up.
    async fn given_up(&self) {
        self.cancel.notified().await
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        let mut slot = lock(self.slot);
        if !slot.as_ref().is_some_and(|current| current.id == self.id) {
            // Given up: the pipeline already belongs to the next question.
            return;
        }
        *slot = None;
        drop(slot);
        if let Some(restore) = self.restore.take() {
            restore();
        }
    }
}

/// Gives up the question in flight if its answer is stuck, telling its task
/// to stop. True when it did: the pipeline is then the caller's to take.
fn give_up_if_stuck(slot: &Slot, now: Instant) -> bool {
    let mut slot = lock(slot);
    let is_stuck = slot.as_ref().is_some_and(|current| {
        let limit = if current.has_shown {
            STUCK_AFTER
        } else {
            STUCK_BEFORE_FIRST_WORD
        };
        current
            .quiet_since
            .is_some_and(|since| now.saturating_duration_since(since) >= limit)
    });
    if !is_stuck {
        return false;
    }
    if let Some(current) = slot.take() {
        // Kept until the task next looks, should it not be waiting just now.
        current.cancel.notify_one();
    }
    true
}

/// Called for every press and release of the recording hotkey.
pub fn on_hotkey(app: &AppHandle, pressed: bool) {
    // Holding the key repeats the press; only the first one is new.
    let was_down = KEY_DOWN.swap(pressed, Ordering::AcqRel);
    let is_new_press = pressed && !was_down;
    let mode = app.state::<AppState>().settings().recording_mode;
    match (mode, pressed) {
        (RecordingMode::PushToTalk, true) => start(app, is_new_press),
        (RecordingMode::PushToTalk, false) => finish(app, None),
        (RecordingMode::Toggle, true) => {
            let recording = matches!(*app.state::<AppState>().phase(), Phase::Recording { .. });
            if recording {
                finish(app, None);
            } else {
                start(app, is_new_press);
            }
        }
        (RecordingMode::Toggle, false) => {}
    }
}

/// How a press of the talk key that asks for a recording turned out.
enum Pressed {
    /// The phase is now `Recording`.
    Recording,
    /// Still answering the previous question, or key auto-repeat.
    Ignored,
    /// The microphone would not open, and the phase is `Idle`. `gave_up`
    /// when this press took the pipeline from a stuck answer first: nothing
    /// else will then tell the overlay that the pipeline is idle.
    Failed { error: anyhow::Error, gave_up: bool },
}

/// Takes the pipeline for a new recording if it is free, or held by a stuck
/// answer that this press gives up.
fn begin_recording(
    phase: &mut Phase,
    slot: &Slot,
    is_new_press: bool,
    generation: u64,
    open: impl FnOnce() -> Result<Recorder>,
) -> Pressed {
    let gave_up = match phase {
        Phase::Idle => false,
        // A stuck answer gives way to the next question.
        Phase::Busy if is_new_press && give_up_if_stuck(slot, Instant::now()) => {
            *phase = Phase::Idle;
            true
        }
        _ => return Pressed::Ignored,
    };
    match open() {
        Ok(recorder) => {
            *phase = Phase::Recording {
                recorder,
                generation,
            };
            Pressed::Recording
        }
        Err(error) => Pressed::Failed { error, gave_up },
    }
}

fn start(app: &AppHandle, is_new_press: bool) {
    let state = app.state::<AppState>();
    let settings = state.settings();
    let generation = state.next_id();
    let pressed = begin_recording(
        &mut state.phase(),
        &IN_FLIGHT,
        is_new_press,
        generation,
        || Recorder::start(&settings.input_device),
    );
    match pressed {
        Pressed::Recording => {}
        Pressed::Ignored => return,
        Pressed::Failed { error, gave_up } => {
            if gave_up {
                // The answer given up no longer owns the pipeline, so its
                // ending will not take the overlay off Thinking.
                overlay::send(
                    app,
                    OverlayEvent::Status {
                        activity: Activity::Idle,
                    },
                );
            }
            overlay::notice(app, Level::Error, format!("{error:#}"));
            return;
        }
    }
    overlay::send(
        app,
        OverlayEvent::Status {
            activity: Activity::Recording,
        },
    );
    // The bubble opens at once and its question fills in as they talk.
    state.live_passes.store(0, Ordering::Relaxed);
    state.live_ms.store(0, Ordering::Relaxed);
    overlay::send(
        app,
        OverlayEvent::Hearing {
            id: generation,
            text: String::new(),
        },
    );
    transcribe_live(app.clone(), generation);

    // Stops the recording at the time limit, and in toggle mode once the
    // speaker has gone quiet.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let limit = Duration::from_secs(settings.max_recording_secs.max(1) as u64);
        let silence_limit = Duration::from_millis(settings.silence_stop_ms as u64);
        let stop_on_silence =
            settings.recording_mode == RecordingMode::Toggle && settings.silence_stop_ms > 0;
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let state = app.state::<AppState>();
            let should_stop = match &*state.phase() {
                Phase::Recording {
                    recorder,
                    generation: current,
                } if *current == generation => {
                    recorder.elapsed() >= limit
                        || (stop_on_silence
                            && recorder
                                .silence()
                                .is_some_and(|quiet| quiet >= silence_limit))
                }
                // This recording already ended some other way.
                _ => return,
            };
            if should_stop {
                finish(&app, Some(generation));
                return;
            }
        }
    });
}

/// Shows what the player has said so far, while they are still saying it.
///
/// whisper.cpp works on whole recordings, so this transcribes what has been
/// recorded, over and over, until the recording ends. Only the last few
/// seconds are gone over each time: what came before is settled at a gap
/// between words and kept as it was heard. The final transcript is made
/// separately, from the whole recording. The overlay types new words out
/// letter by letter.
fn transcribe_live(app: AppHandle, generation: u64) {
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let settings = state.settings();
        let Ok(transcriber) = state.transcriber() else {
            return;
        };
        let hear = |samples: &[f32]| {
            let started = Instant::now();
            let heard = transcriber.transcribe(Request {
                samples,
                language: &settings.language,
                threads: settings.whisper_threads,
                // The game's vocabulary, which helps with names, doubles
                // the time a pass takes. It is kept for the final pass.
                prompt: "",
                quick: true,
            });
            state.live_passes.fetch_add(1, Ordering::Relaxed);
            state
                .live_ms
                .fetch_add(started.elapsed().as_millis() as u64, Ordering::Relaxed);
            heard
        };
        // Text for the audio before `settled_to`, which is not heard again.
        let mut settled = String::new();
        let mut settled_to = 0;
        loop {
            std::thread::sleep(LIVE_PAUSE);
            let samples = match &*state.phase() {
                Phase::Recording {
                    recorder,
                    generation: current,
                } if *current == generation => recorder.so_far(),
                _ => return,
            };
            if samples.len() - settled_to > LIVE_WINDOW {
                if let Some(cut) = quiet_cut(&samples[settled_to..]) {
                    let head = &samples[settled_to..settled_to + cut];
                    if audio::rms(head) >= SILENT_RMS {
                        if let Ok(text) = hear(head) {
                            settled = join_words(&settled, &without_loops(&text));
                        }
                    }
                    settled_to += cut;
                }
            }
            // Only up to the last sound: given a silent tail, whisper fills
            // it with words nobody said.
            let window = &samples[settled_to..];
            let window = &window[..spoken_end(window)];
            let long_enough =
                window.len() as u64 * 1000 >= LIVE_MIN.as_millis() as u64 * WHISPER_RATE as u64;
            let text = if long_enough && audio::rms(window) >= SILENT_RMS {
                let Ok(text) = hear(window) else { continue };
                join_words(&settled, &without_loops(&text))
            } else if settled.is_empty() {
                continue;
            } else {
                settled.clone()
            };
            // Checked and sent under the lock, so a pass that finishes late
            // cannot overwrite the final transcript.
            let phase = state.phase();
            match &*phase {
                Phase::Recording {
                    generation: current,
                    ..
                } if *current == generation => {
                    overlay::send(
                        &app,
                        OverlayEvent::Hearing {
                            id: generation,
                            text,
                        },
                    );
                }
                _ => return,
            }
        }
    });
}

/// How much of the audio to listen to: up to a little after the last
/// stretch loud enough to be speech. All of it when it ends in speech.
fn spoken_end(window: &[f32]) -> usize {
    const TAIL: usize = WHISPER_RATE as usize * 3 / 10;
    let mut end = window.len();
    while end >= CUT_BLOCK && audio::rms(&window[end - CUT_BLOCK..end]) < SILENT_RMS {
        end -= CUT_BLOCK;
    }
    if end < CUT_BLOCK {
        return 0;
    }
    (end + TAIL).min(window.len())
}

/// Cuts a quick pass off where it starts repeating itself.
///
/// Rushed through a shortened window, whisper sometimes loops: the sentence
/// again and again, or one stray word until it runs out of room. Nobody
/// asks a coach the same sentence twice running, so a sentence repeated is
/// kept once, and a word or two repeated over and over are dropped whole.
fn without_loops(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let same = |a: &str, b: &str| {
        let bare = |word: &str| {
            word.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        };
        bare(a) == bare(b)
    };
    for start in 0..words.len() {
        // (length of the repeated run, times it must appear to count)
        for (length, needed) in [
            (1, 4),
            (2, 3),
            (3, 2),
            (4, 2),
            (5, 2),
            (6, 2),
            (7, 2),
            (8, 2),
        ] {
            let repeats = (1..)
                .take_while(|turn| {
                    let from = start + turn * length;
                    from + length <= words.len()
                        && (0..length).all(|at| same(words[start + at], words[from + at]))
                })
                .count()
                + 1;
            if repeats >= needed {
                let keep = if length >= 3 { start + length } else { start };
                return words[..keep].join(" ");
            }
        }
    }
    text.to_string()
}

fn join_words(before: &str, after: &str) -> String {
    match (before.trim(), after.trim()) {
        ("", after) => after.to_string(),
        (before, "") => before.to_string(),
        (before, after) => format!("{before} {after}"),
    }
}

/// Ends the current recording and hands it to the rest of the pipeline.
/// With `only_generation`, does nothing unless that recording is still the
/// current one.
fn finish(app: &AppHandle, only_generation: Option<u64>) {
    let state = app.state::<AppState>();
    let (recorder, id) = {
        let mut phase = state.phase();
        match &*phase {
            Phase::Recording { generation, .. }
                if only_generation.is_none_or(|wanted| wanted == *generation) => {}
            _ => return,
        }
        match std::mem::replace(&mut *phase, Phase::Busy) {
            Phase::Recording {
                recorder,
                generation,
            } => (recorder, generation),
            _ => unreachable!("phase was checked to be Recording under the same lock"),
        }
    };
    let owner = Owner::claim(app, id);
    // The moment the key is let go, the bubble stops showing a recording.
    overlay::send(app, OverlayEvent::Heard { id });
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Back to idle when this task ends, however it ends.
        let owner = owner;
        match process(&app, recorder, &owner).await {
            Ok(true) => {}
            // Nothing was asked, so the bubble has nothing to show.
            Ok(false) => overlay::send(&app, OverlayEvent::Dismiss { id }),
            Err(err) => {
                overlay::send(&app, OverlayEvent::Dismiss { id });
                overlay::notice(&app, Level::Error, format!("{err:#}"));
            }
        }
    });
}

/// Turns a finished recording into a question and answers it in the
/// owner's bubble. Returns false when the recording held no question.
async fn process(app: &AppHandle, recorder: Recorder, owner: &Owner) -> Result<bool> {
    let state = app.state::<AppState>();
    let settings = state.settings();
    let samples = tokio::task::spawn_blocking(move || recorder.stop())
        .await
        .map_err(|err| anyhow!("stopping the recording: {err}"))??;

    let duration = Duration::from_secs_f64(samples.len() as f64 / WHISPER_RATE as f64);
    let mut heard = Heard {
        recording_ms: duration.as_millis() as u64,
        live_passes: state.live_passes.load(Ordering::Relaxed) as u32,
        live_ms: state.live_ms.load(Ordering::Relaxed),
        transcribe_ms: 0,
    };
    // A recording that never becomes a question is traced too: "why did
    // nothing happen" is the question most worth being able to answer.
    let dropped = |heard: &Heard, why: &str| {
        let mut record = Trace::start(&state.profile.id, "", Some(heard.clone()));
        record.route = "dropped".to_string();
        record.error = Some(why.to_string());
        if settings.trace_enabled {
            let _ = trace::write(&record);
        }
        // Shared like any other trace when the player has agreed to that.
        telemetry::trace(&record, || state.answerer().kb.store.version().ok());
    };
    if duration < MIN_RECORDING {
        let hint = match settings.recording_mode {
            RecordingMode::PushToTalk => format!("Hold {} while you speak.", settings.hotkey),
            RecordingMode::Toggle => "That was too short to hear.".to_string(),
        };
        overlay::notice(app, Level::Info, hint);
        dropped(&heard, "recording shorter than the minimum");
        return Ok(false);
    }
    if audio::rms(&samples) < SILENT_RMS {
        overlay::notice(
            app,
            Level::Info,
            "Didn't hear anything. Is the right microphone selected?",
        );
        dropped(&heard, "recording was silent");
        return Ok(false);
    }

    overlay::send(
        app,
        OverlayEvent::Status {
            activity: Activity::Transcribing,
        },
    );
    let transcriber = state.transcriber()?;
    let prompt = state.speech_prompt();
    let transcribing = Instant::now();
    let (language, threads) = (settings.language.clone(), settings.whisper_threads);
    let transcribed = tokio::task::spawn_blocking(move || {
        transcriber.transcribe(Request {
            samples: &samples,
            language: &language,
            threads,
            prompt: &prompt,
            // The thorough pass takes several seconds while a game has the
            // processor busy, with the player waiting; this one takes
            // about one, and hears a short question just as well.
            quick: true,
        })
    })
    .await
    .map_err(|err| anyhow!("transcription crashed: {err}"))
    .and_then(|result| result);
    heard.transcribe_ms = transcribing.elapsed().as_millis() as u64;
    let question = match transcribed {
        Ok(question) => question,
        Err(err) => {
            dropped(&heard, &format!("{err:#}"));
            return Err(err);
        }
    };
    if question.is_empty() {
        overlay::notice(app, Level::Info, "Didn't catch that.");
        dropped(&heard, "transcript was empty");
        return Ok(false);
    }
    // A failed answer is already shown in its bubble.
    let _ = answer(app, owner, &question, Some(heard)).await;
    Ok(true)
}

/// Answers the owner's question in its bubble, streaming the text in. Ends
/// early, with an error, if the player gives the question up.
async fn answer(
    app: &AppHandle,
    owner: &Owner,
    question: &str,
    heard: Option<Heard>,
) -> Result<Answer> {
    let id = owner.id;
    let state = app.state::<AppState>();
    overlay::send(
        app,
        OverlayEvent::Question {
            id,
            text: question.to_string(),
        },
    );
    overlay::send(
        app,
        OverlayEvent::Status {
            activity: Activity::Thinking,
        },
    );
    owner.begin();
    let answerer = state.answerer();
    let answering = answerer.answer_showing(question, heard, |shown| {
        owner.shown(shown);
        overlay::send(
            app,
            OverlayEvent::Token {
                id,
                delta: shown.text().to_string(),
            },
        )
    });
    let result = tokio::select! {
        result = answering => result,
        _ = owner.given_up() => Err(anyhow!(GAVE_UP)),
    };
    match &result {
        Ok(answer) => overlay::send(
            app,
            OverlayEvent::Done {
                id,
                text: answer.text.clone(),
                sources: answer.sources.clone(),
            },
        ),
        Err(err) => overlay::send(
            app,
            OverlayEvent::Failed {
                id,
                error: format!("{err:#}"),
            },
        ),
    }
    result
}

/// Answers a typed question through the same path as a spoken one.
///
/// The outer error means the question was never asked (it was empty, or the
/// pipeline was busy) and nothing was shown. The inner one is a failed
/// answer, which the overlay has already shown in the question's bubble.
pub async fn ask_text(app: &AppHandle, question: &str) -> Result<Result<Answer>> {
    let question = question.trim();
    if question.is_empty() {
        bail!("type a question first");
    }
    {
        let state = app.state::<AppState>();
        let mut phase = state.phase();
        if !matches!(*phase, Phase::Idle) {
            bail!("SPECTRE is busy with another question");
        }
        *phase = Phase::Busy;
    }
    // Back to idle when this returns, or if the caller stops waiting for it.
    let owner = Owner::claim(app, app.state::<AppState>().next_id());
    let result = answer(app, &owner, question, None).await;
    Ok(result)
}

/// Discards a recording in progress and goes back to idle. Does nothing
/// while a question is being transcribed or answered.
pub fn cancel_recording(app: &AppHandle) {
    let state = app.state::<AppState>();
    {
        let mut phase = state.phase();
        if !matches!(*phase, Phase::Recording { .. }) {
            return;
        }
        if let Phase::Recording {
            recorder,
            generation,
        } = std::mem::replace(&mut *phase, Phase::Idle)
        {
            let _ = recorder.stop();
            overlay::send(app, OverlayEvent::Dismiss { id: generation });
        }
    }
    overlay::send(
        app,
        OverlayEvent::Status {
            activity: Activity::Idle,
        },
    );
}

/// Drops any recording in progress, closing the microphone, and takes no
/// more: for shutdown.
pub fn abort_recording(app: &AppHandle) {
    let state = app.state::<AppState>();
    let previous = std::mem::replace(&mut *state.phase(), Phase::Busy);
    if let Phase::Recording { recorder, .. } = previous {
        let _ = recorder.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pipeline of its own for one test: a slot, and a phase that is
    /// `Busy` with a question owned through the slot.
    fn busy_pipeline(id: u64) -> (&'static Slot, Arc<Mutex<Phase>>, Owner) {
        let slot: &'static Slot = Box::leak(Box::new(Mutex::new(None)));
        let phase = Arc::new(Mutex::new(Phase::Busy));
        let restored = phase.clone();
        let owner = Owner::new(slot, id, move || *restored.lock().unwrap() = Phase::Idle);
        (slot, phase, owner)
    }

    fn is_idle(phase: &Mutex<Phase>) -> bool {
        matches!(
            *phase
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            Phase::Idle
        )
    }

    #[tokio::test]
    async fn a_panicking_answer_returns_the_phase_to_idle() {
        let (slot, phase, owner) = busy_pipeline(1);
        let task = tokio::spawn(async move {
            let _owner = owner;
            tokio::task::yield_now().await;
            panic!("the answer blew up");
        });
        assert!(task.await.unwrap_err().is_panic());
        assert!(is_idle(&phase));
        assert!(lock(slot).is_none());
    }

    #[tokio::test]
    async fn a_timed_out_answer_returns_the_phase_to_idle() {
        async fn answer_that_times_out(_owner: &Owner) -> Result<()> {
            Err(spectre_core::ollama::ChatTimedOut)?;
            unreachable!("the error above returns early");
        }
        let (slot, phase, owner) = busy_pipeline(1);
        let task = tokio::spawn(async move {
            let owner = owner;
            answer_that_times_out(&owner).await
        });
        assert!(task.await.unwrap().is_err());
        assert!(is_idle(&phase));
        assert!(lock(slot).is_none());
    }

    #[tokio::test]
    async fn an_answer_nobody_waits_for_returns_the_phase_to_idle() {
        let (_slot, phase, owner) = busy_pipeline(1);
        let task = tokio::spawn(async move {
            let _owner = owner;
            std::future::pending::<()>().await;
        });
        tokio::task::yield_now().await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(is_idle(&phase));
    }

    #[tokio::test]
    async fn a_new_press_gives_up_a_stuck_answer() {
        let (slot, phase, owner) = busy_pipeline(1);
        let now = Instant::now();
        // Transcribing: nothing to give up yet.
        assert!(!give_up_if_stuck(slot, now + STUCK_BEFORE_FIRST_WORD * 2));
        owner.begin();
        owner.progress();
        // Words are still arriving.
        assert!(!give_up_if_stuck(slot, Instant::now()));
        assert!(lock(slot).is_some());

        assert!(give_up_if_stuck(slot, Instant::now() + STUCK_AFTER));
        // The stuck answer's task is told to stop, even though it only
        // starts waiting for that now.
        tokio::time::timeout(Duration::from_secs(5), owner.given_up())
            .await
            .expect("the stuck answer was not told to stop");
        // The next question owns the pipeline from here on, and the old
        // one ending must not hand it back from under that question.
        let next = Owner::new(slot, 2, || {});
        drop(owner);
        assert!(!is_idle(&phase));
        assert!(lock(slot).as_ref().is_some_and(|current| current.id == 2));
        drop(next);
        assert!(lock(slot).is_none());
    }

    #[test]
    fn an_answer_slow_to_start_is_not_given_up() {
        let (slot, _phase, owner) = busy_pipeline(1);
        owner.begin();
        // Searching, or loading the model: silent, but not stuck.
        let soon = Instant::now() + STUCK_AFTER * 2;
        assert!(soon < Instant::now() + STUCK_BEFORE_FIRST_WORD);
        assert!(!give_up_if_stuck(slot, soon));
        assert!(lock(slot).is_some());
        // The first word arrives, and from then on silence is short-lived.
        owner.progress();
        assert!(!give_up_if_stuck(
            slot,
            Instant::now() + STUCK_AFTER - Duration::from_secs(1)
        ));
        assert!(give_up_if_stuck(slot, Instant::now() + STUCK_AFTER));
    }

    #[test]
    fn a_notice_is_not_the_answers_first_word() {
        let (slot, _phase, owner) = busy_pipeline(1);
        owner.begin();
        // "Noted: ..." goes up at once; the model has yet to load.
        owner.shown(Shown::Notice("Noted: **Ghost Orb**.\n\n"));
        assert!(!give_up_if_stuck(slot, Instant::now() + STUCK_AFTER * 2));
        assert!(lock(slot).is_some());
        // From the answer's own first word on, silence is short-lived.
        owner.shown(Shown::Text("Hide"));
        assert!(!give_up_if_stuck(
            slot,
            Instant::now() + STUCK_AFTER - Duration::from_secs(1)
        ));
        assert!(give_up_if_stuck(slot, Instant::now() + STUCK_AFTER));
    }

    #[test]
    fn an_answer_that_never_starts_is_given_up() {
        let (slot, _phase, owner) = busy_pipeline(1);
        owner.begin();
        assert!(!give_up_if_stuck(
            slot,
            Instant::now() + STUCK_BEFORE_FIRST_WORD - Duration::from_secs(1)
        ));
        assert!(give_up_if_stuck(
            slot,
            Instant::now() + STUCK_BEFORE_FIRST_WORD
        ));
        assert!(lock(slot).is_none());
    }

    #[test]
    fn a_press_that_gives_up_an_answer_but_cannot_record_leaves_the_pipeline_idle() {
        let no_microphone = || Err(anyhow!("no microphone"));
        let (slot, _phase, owner) = busy_pipeline(1);
        owner.begin();
        // The answer has been silent since long before this press.
        lock(slot).as_mut().unwrap().quiet_since =
            Instant::now().checked_sub(STUCK_BEFORE_FIRST_WORD);
        assert!(lock(slot).as_ref().unwrap().quiet_since.is_some());

        let mut phase = Phase::Busy;
        let pressed = begin_recording(&mut phase, slot, true, 2, no_microphone);
        // The overlay is told: the answer given up no longer will.
        assert!(matches!(pressed, Pressed::Failed { gave_up: true, .. }));
        assert!(matches!(phase, Phase::Idle));
        assert!(lock(slot).is_none());

        // With nothing given up the overlay was never on Thinking.
        let pressed = begin_recording(&mut phase, slot, true, 3, no_microphone);
        assert!(matches!(pressed, Pressed::Failed { gave_up: false, .. }));
        assert!(matches!(phase, Phase::Idle));

        // A healthy answer keeps the pipeline, and the microphone stays shut.
        let (slot, _phase, owner) = busy_pipeline(4);
        owner.begin();
        let mut phase = Phase::Busy;
        let pressed = begin_recording(&mut phase, slot, true, 5, || {
            panic!("the microphone was opened")
        });
        assert!(matches!(pressed, Pressed::Ignored));
        assert!(matches!(phase, Phase::Busy));
        assert!(lock(slot).is_some());
    }

    #[test]
    fn a_looping_quick_pass_is_cut_where_it_starts_repeating() {
        assert_eq!(
            without_loops(
                "I have ultraviolet rays. I have ultraviolet rays. I have ultraviolet rays. I have"
            ),
            "I have ultraviolet rays."
        );
        assert_eq!(
            without_loops(
                "I have ultraviolet rays and freezing temps. water water water water water"
            ),
            "I have ultraviolet rays and freezing temps."
        );
        let plain = "I found the ghost room, how do I tell what ghost it is?";
        assert_eq!(without_loops(plain), plain);
        assert_eq!(
            without_loops("no no, it is the other one"),
            "no no, it is the other one"
        );
    }

    #[test]
    fn listens_only_up_to_the_last_sound() {
        let second = WHISPER_RATE as usize;
        let mut window = vec![0.2_f32; 4 * second];
        window[2 * second..].fill(0.0);
        let end = spoken_end(&window);
        assert!(
            (2 * second..=2 * second + second / 2).contains(&end),
            "ended at {end}"
        );
        assert_eq!(spoken_end(&vec![0.2_f32; second]), second);
        assert_eq!(spoken_end(&vec![0.0_f32; second]), 0);
    }

    #[test]
    fn splits_audio_at_its_quietest_stretch() {
        let second = WHISPER_RATE as usize;
        let mut window = vec![0.2_f32; 6 * second];
        // A pause between words, three and a half seconds in.
        window[3 * second + second / 2..4 * second].fill(0.0);
        let cut = quiet_cut(&window).unwrap();
        assert!(
            (3 * second + second / 2..4 * second).contains(&cut),
            "cut at {cut}"
        );
        // Too short to leave anything worth settling.
        assert_eq!(quiet_cut(&window[..2 * second]), None);
    }

    #[test]
    fn joins_settled_and_new_words() {
        assert_eq!(join_words("", " what does "), "what does");
        assert_eq!(
            join_words("what does", " the Deogen do"),
            "what does the Deogen do"
        );
        assert_eq!(join_words("what does", ""), "what does");
    }
}
