//! The voice pipeline: hotkey → record → transcribe → answer → overlay.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use spectre_core::answer::Answer;
use spectre_core::settings::RecordingMode;
use spectre_core::telemetry;
use spectre_core::trace::{self, Heard, Trace};
use tauri::{AppHandle, Manager};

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

fn set_idle(app: &AppHandle) {
    *app.state::<AppState>().phase() = Phase::Idle;
    overlay::send(
        app,
        OverlayEvent::Status {
            activity: Activity::Idle,
        },
    );
}

/// Called for every press and release of the recording hotkey.
pub fn on_hotkey(app: &AppHandle, pressed: bool) {
    let mode = app.state::<AppState>().settings().recording_mode;
    match (mode, pressed) {
        (RecordingMode::PushToTalk, true) => start(app),
        (RecordingMode::PushToTalk, false) => finish(app, None),
        (RecordingMode::Toggle, true) => {
            let recording = matches!(*app.state::<AppState>().phase(), Phase::Recording { .. });
            if recording {
                finish(app, None);
            } else {
                start(app);
            }
        }
        (RecordingMode::Toggle, false) => {}
    }
}

fn start(app: &AppHandle) {
    let state = app.state::<AppState>();
    let settings = state.settings();
    let generation = state.next_id();
    {
        let mut phase = state.phase();
        if !matches!(*phase, Phase::Idle) {
            // Still answering the previous question, or key auto-repeat.
            return;
        }
        match Recorder::start(&settings.input_device) {
            Ok(recorder) => {
                *phase = Phase::Recording {
                    recorder,
                    generation,
                }
            }
            Err(err) => {
                drop(phase);
                overlay::notice(app, Level::Error, format!("{err:#}"));
                return;
            }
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
    // The moment the key is let go, the bubble stops showing a recording.
    overlay::send(app, OverlayEvent::Heard { id });
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        match process(&app, recorder, id).await {
            Ok(true) => {}
            // Nothing was asked, so the bubble has nothing to show.
            Ok(false) => overlay::send(&app, OverlayEvent::Dismiss { id }),
            Err(err) => {
                overlay::send(&app, OverlayEvent::Dismiss { id });
                overlay::notice(&app, Level::Error, format!("{err:#}"));
            }
        }
        set_idle(&app);
    });
}

/// Turns a finished recording into a question and answers it in the bubble
/// `id`. Returns false when the recording held no question.
async fn process(app: &AppHandle, recorder: Recorder, id: u64) -> Result<bool> {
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
    let _ = answer(app, id, &question, Some(heard)).await;
    Ok(true)
}

/// Answers a question in the exchange `id`, streaming the text in.
async fn answer(app: &AppHandle, id: u64, question: &str, heard: Option<Heard>) -> Result<Answer> {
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
    let result = state
        .answerer()
        .answer(question, heard, |delta| {
            overlay::send(
                app,
                OverlayEvent::Token {
                    id,
                    delta: delta.to_string(),
                },
            )
        })
        .await;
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
    let id = app.state::<AppState>().next_id();
    let result = answer(app, id, question, None).await;
    set_idle(app);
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
