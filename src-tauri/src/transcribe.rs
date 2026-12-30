//! Transcription Manager: speech to text with whisper.cpp, in-process.

use std::path::Path;
use std::sync::OnceLock;

use anyhow::{anyhow, Context, Result};
use regex::Regex;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

pub struct Transcriber {
    context: WhisperContext,
}

pub struct Request<'a> {
    /// 16 kHz mono samples.
    pub samples: &'a [f32],
    /// Language code, or "auto".
    pub language: &'a str,
    pub threads: u32,
    /// Vocabulary hint: game terms whisper would otherwise mishear.
    pub prompt: &'a str,
    /// Trade a little accuracy for speed, for the running transcript shown
    /// while the player is still talking. The final pass leaves this off.
    pub quick: bool,
}

/// whisper.cpp encodes audio in 20 ms frames and a full 30 second window of
/// them, however short the recording. A quick pass encodes only as many
/// frames as there is audio, plus this margin.
const FRAMES_PER_SECOND: usize = 50;
const FULL_WINDOW_FRAMES: usize = 1500;
const FRAME_MARGIN: usize = 96;
/// Fast speech runs to about four words a second, around six tokens.
const QUICK_TOKENS_PER_SECOND: usize = 8;

impl Transcriber {
    pub fn load(model: &Path) -> Result<Self> {
        // whisper.cpp logs to stderr unless told otherwise.
        whisper_rs::install_logging_hooks();
        let path = model
            .to_str()
            .context("whisper model path is not valid UTF-8")?;
        let context = WhisperContext::new_with_params(path, WhisperContextParameters::default())
            .map_err(|err| anyhow!("loading whisper model {}: {err}", model.display()))?;
        Ok(Self { context })
    }

    pub fn transcribe(&self, request: Request<'_>) -> Result<String> {
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(request.threads.max(1) as i32);
        params.set_language(Some(request.language).filter(|language| *language != "auto"));
        params.set_translate(false);
        params.set_no_context(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_special(false);
        params.set_print_timestamps(false);
        if !request.prompt.is_empty() {
            params.set_initial_prompt(request.prompt);
        }
        if request.quick {
            let frames = request.samples.len() * FRAMES_PER_SECOND / 16_000 + FRAME_MARGIN;
            params.set_audio_ctx(frames.min(FULL_WINDOW_FRAMES) as i32);
            // With a shortened window the model can loop, repeating the
            // sentence until it runs out of room. One segment with no
            // timestamps, capped at a length speech cannot exceed, stops that.
            params.set_single_segment(true);
            params.set_no_timestamps(true);
            params.set_temperature_inc(0.0);
            let seconds = request.samples.len() / 16_000 + 1;
            params.set_max_tokens((seconds * QUICK_TOKENS_PER_SECOND) as i32);
        }

        let mut state = self
            .context
            .create_state()
            .map_err(|err| anyhow!("whisper: {err}"))?;
        state
            .full(params, request.samples)
            .map_err(|err| anyhow!("transcription failed: {err}"))?;
        let segments = state
            .full_n_segments()
            .map_err(|err| anyhow!("whisper: {err}"))?;
        let mut text = String::new();
        for segment in 0..segments {
            text.push_str(
                &state
                    .full_get_segment_text(segment)
                    .map_err(|err| anyhow!("whisper: {err}"))?,
            );
        }
        Ok(clean(&text))
    }
}

/// Removes whisper's non-speech annotations ("[BLANK_AUDIO]", "(wind)") and
/// tidies whitespace. What is left is empty when nothing was said.
fn clean(text: &str) -> String {
    static NOISE: OnceLock<Regex> = OnceLock::new();
    let noise =
        NOISE.get_or_init(|| Regex::new(r"\[[^\]]*\]|\([^)]*\)|\*[^*]*\*").expect("valid pattern"));
    noise
        .replace_all(text, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// End-to-end check of the whisper model against a real recording.
    ///
    /// Needs files that are not in the repository, so it is ignored unless
    /// asked for: set `SPECTRE_TEST_MODEL` to a ggml model and
    /// `SPECTRE_TEST_WAV` to a 16 kHz mono 16-bit WAV, then run
    /// `cargo test -p spectre -- --ignored`. `SPECTRE_TEST_EXPECT` is a word
    /// the transcript must contain.
    #[test]
    #[ignore = "needs a whisper model and a recording"]
    fn transcribes_a_recording() {
        let model = std::env::var("SPECTRE_TEST_MODEL").expect("SPECTRE_TEST_MODEL");
        let wav =
            std::fs::read(std::env::var("SPECTRE_TEST_WAV").expect("SPECTRE_TEST_WAV")).unwrap();
        let data = wav
            .windows(4)
            .position(|tag| tag == b"data")
            .expect("WAV data chunk")
            + 8;
        let samples: Vec<f32> = wav[data..]
            .chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32_768.0)
            .collect();
        let transcriber = Transcriber::load(Path::new(&model)).unwrap();
        let threads = std::env::var("SPECTRE_TEST_THREADS")
            .ok()
            .and_then(|threads| threads.parse().ok())
            .unwrap_or(4);
        let started = std::time::Instant::now();
        let text = transcriber
            .transcribe(Request {
                samples: &samples,
                language: "en",
                threads,
                prompt: &std::env::var("SPECTRE_TEST_PROMPT").unwrap_or_default(),
                quick: std::env::var_os("SPECTRE_TEST_QUICK").is_some(),
            })
            .unwrap();
        println!("transcript ({} ms): {text}", started.elapsed().as_millis());
        if let Ok(expected) = std::env::var("SPECTRE_TEST_EXPECT") {
            assert!(
                text.to_lowercase().contains(&expected.to_lowercase()),
                "got: {text}"
            );
        }
    }

    #[test]
    fn strips_non_speech_annotations() {
        assert_eq!(clean(" [BLANK_AUDIO] "), "");
        assert_eq!(
            clean("(wind blowing) What does  the Deogen do? [music]"),
            "What does the Deogen do?"
        );
    }
}
