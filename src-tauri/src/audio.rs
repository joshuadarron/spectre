//! Audio Manager: microphone capture.
//!
//! The microphone is opened by [`Recorder::start`] and closed by
//! [`Recorder::stop`] (or by dropping the recorder). Nothing else in SPECTRE
//! touches an input device, so there is no audio capture outside a recording
//! the user started with the hotkey.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;

/// The sample rate whisper.cpp expects.
pub const WHISPER_RATE: u32 = 16_000;
/// Block loudness (RMS) above which a block counts as speech.
const VOICE_RMS: f32 = 0.015;

struct Capture {
    /// The microphone's own sample rate.
    rate: u32,
    channels: usize,
    started: Instant,
    samples: Mutex<Vec<f32>>,
    heard_voice: AtomicBool,
    last_voice_ms: AtomicU64,
    error: Mutex<Option<String>>,
}

impl Capture {
    /// Receives one block of interleaved samples from the audio thread.
    fn push(&self, interleaved: impl Iterator<Item = f32>) {
        let mut samples = self
            .samples
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let before = samples.len();
        let mut frame_sum = 0.0;
        let mut in_frame = 0;
        for sample in interleaved {
            frame_sum += sample;
            in_frame += 1;
            if in_frame == self.channels {
                samples.push(frame_sum / self.channels as f32);
                frame_sum = 0.0;
                in_frame = 0;
            }
        }
        let block = &samples[before..];
        if block.is_empty() {
            return;
        }
        let rms = (block.iter().map(|s| s * s).sum::<f32>() / block.len() as f32).sqrt();
        if rms >= VOICE_RMS {
            self.heard_voice.store(true, Ordering::Relaxed);
            self.last_voice_ms
                .store(self.started.elapsed().as_millis() as u64, Ordering::Relaxed);
        }
    }
}

pub struct Recorder {
    capture: Arc<Capture>,
    stop: mpsc::Sender<()>,
    thread: JoinHandle<Result<u32>>,
}

/// Names of the available input devices.
pub fn input_devices() -> Result<Vec<String>> {
    Ok(cpal::default_host()
        .input_devices()?
        .filter_map(|device| device.name().ok())
        .collect())
}

fn find_device(name: &str) -> Result<cpal::Device> {
    let host = cpal::default_host();
    if name.is_empty() {
        return host.default_input_device().context("no microphone found");
    }
    host.input_devices()?
        .find(|device| device.name().is_ok_and(|found| found == name))
        .with_context(|| format!("microphone '{name}' is not connected"))
}

impl Recorder {
    /// Opens the microphone and starts capturing. Returns once audio is
    /// flowing, or with the reason it could not start.
    pub fn start(device_name: &str) -> Result<Self> {
        let device_name = device_name.to_string();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<Arc<Capture>>>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();

        // cpal streams cannot move between threads, so the stream lives and
        // dies on this one.
        let thread = std::thread::spawn(move || -> Result<u32> {
            let opened = (|| -> Result<(cpal::Stream, Arc<Capture>, u32)> {
                let device = find_device(&device_name)?;
                let config = device
                    .default_input_config()
                    .context("reading microphone format")?;
                let rate = config.sample_rate().0;
                let capture = Arc::new(Capture {
                    rate,
                    channels: config.channels() as usize,
                    started: Instant::now(),
                    samples: Mutex::new(Vec::with_capacity(rate as usize * 10)),
                    heard_voice: AtomicBool::new(false),
                    last_voice_ms: AtomicU64::new(0),
                    error: Mutex::new(None),
                });
                let on_error = {
                    let capture = capture.clone();
                    move |err: cpal::StreamError| {
                        *capture.error.lock().unwrap_or_else(|p| p.into_inner()) =
                            Some(err.to_string());
                    }
                };
                let format = config.sample_format();
                let stream_config: cpal::StreamConfig = config.into();
                let sink = capture.clone();
                let stream = match format {
                    SampleFormat::F32 => device.build_input_stream(
                        &stream_config,
                        move |data: &[f32], _: &_| sink.push(data.iter().copied()),
                        on_error,
                        None,
                    ),
                    SampleFormat::I16 => device.build_input_stream(
                        &stream_config,
                        move |data: &[i16], _: &_| {
                            sink.push(data.iter().map(|s| *s as f32 / 32_768.0))
                        },
                        on_error,
                        None,
                    ),
                    SampleFormat::U16 => device.build_input_stream(
                        &stream_config,
                        move |data: &[u16], _: &_| {
                            sink.push(data.iter().map(|s| (*s as f32 - 32_768.0) / 32_768.0))
                        },
                        on_error,
                        None,
                    ),
                    other => bail!("unsupported microphone sample format {other:?}"),
                }
                .context("opening the microphone")?;
                stream.play().context("starting the microphone")?;
                Ok((stream, capture, rate))
            })();
            match opened {
                Ok((stream, capture, rate)) => {
                    let _ = ready_tx.send(Ok(capture));
                    // Blocks until stop() is called or the recorder is dropped.
                    let _ = stop_rx.recv();
                    drop(stream);
                    Ok(rate)
                }
                Err(err) => {
                    let message = format!("{err:#}");
                    let _ = ready_tx.send(Err(err));
                    Err(anyhow!(message))
                }
            }
        });

        let capture = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| anyhow!("the microphone did not start within 5 seconds"))??;
        Ok(Self {
            capture,
            stop: stop_tx,
            thread,
        })
    }

    pub fn elapsed(&self) -> Duration {
        self.capture.started.elapsed()
    }

    /// How long it has been quiet since speech was last heard. `None` until
    /// any speech has been heard, so a slow start is not cut off.
    pub fn silence(&self) -> Option<Duration> {
        if !self.capture.heard_voice.load(Ordering::Relaxed) {
            return None;
        }
        let last = Duration::from_millis(self.capture.last_voice_ms.load(Ordering::Relaxed));
        Some(self.elapsed().saturating_sub(last))
    }

    /// What has been recorded so far, as 16 kHz mono. The recording goes on.
    pub fn so_far(&self) -> Vec<f32> {
        let samples = self
            .capture
            .samples
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        resample(&samples, self.capture.rate, WHISPER_RATE)
    }

    /// Closes the microphone and returns what was recorded as 16 kHz mono.
    pub fn stop(self) -> Result<Vec<f32>> {
        let _ = self.stop.send(());
        let rate = self
            .thread
            .join()
            .map_err(|_| anyhow!("the recording thread crashed"))??;
        if let Some(error) = self
            .capture
            .error
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            bail!("microphone error: {error}");
        }
        let samples = std::mem::take(
            &mut *self
                .capture
                .samples
                .lock()
                .unwrap_or_else(|p| p.into_inner()),
        );
        Ok(resample(&samples, rate, WHISPER_RATE))
    }
}

/// Root-mean-square loudness of a recording.
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Converts between sample rates by averaging the input samples that fall
/// under each output sample (when slowing down) or interpolating between
/// neighbours (when speeding up). Plenty for speech headed to whisper.
pub fn resample(samples: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || samples.is_empty() {
        return samples.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let out_len = (samples.len() as f64 / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    for index in 0..out_len {
        let start = index as f64 * ratio;
        if ratio >= 1.0 {
            let first = start as usize;
            let last = (((index + 1) as f64 * ratio) as usize).clamp(first + 1, samples.len());
            let window = &samples[first..last];
            out.push(window.iter().sum::<f32>() / window.len() as f32);
        } else {
            let left = start as usize;
            let right = (left + 1).min(samples.len() - 1);
            let weight = (start - left as f64) as f32;
            out.push(samples[left] * (1.0 - weight) + samples[right] * weight);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsampling_averages_and_keeps_duration() {
        let input: Vec<f32> = (0..48_000)
            .map(|i| if i % 3 == 0 { 3.0 } else { 0.0 })
            .collect();
        let output = resample(&input, 48_000, 16_000);
        assert_eq!(output.len(), 16_000);
        assert!(output.iter().all(|sample| (*sample - 1.0).abs() < 1e-6));
    }

    #[test]
    fn handles_non_integer_ratios() {
        let output = resample(&vec![0.5; 44_100], 44_100, 16_000);
        assert_eq!(output.len(), 16_000);
        assert!(output.iter().all(|sample| (*sample - 0.5).abs() < 1e-6));
    }

    #[test]
    fn mixes_channels_to_mono_and_detects_voice() {
        let capture = Capture {
            rate: 16_000,
            channels: 2,
            started: Instant::now(),
            samples: Mutex::new(Vec::new()),
            heard_voice: AtomicBool::new(false),
            last_voice_ms: AtomicU64::new(0),
            error: Mutex::new(None),
        };
        capture.push([0.0, 0.002, 0.002, 0.0].into_iter());
        assert_eq!(*capture.samples.lock().unwrap(), vec![0.001, 0.001]);
        assert!(!capture.heard_voice.load(Ordering::Relaxed));
        capture.push([0.5, 0.3].into_iter());
        assert!(capture.heard_voice.load(Ordering::Relaxed));
    }
}
