//! Microphone capture for dictation (cpal): device stream into a raw PCM16
//! buffer at the device's own rate, with the two capture-safety mechanics
//! the spec (#193) requires from this slice — the first-non-silent gate and
//! generation-token start/cancel. Normalization to 16 kHz happens once, at
//! finalize, on the whole take.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SizedSample};

use super::gate::SilenceGate;

/// Generation token shared by the orchestrator and live capture callbacks:
/// starting a new take increments it, so any callback holding a stale
/// token silently stops feeding audio. The same increment serves as cancel.
#[derive(Debug, Default, Clone)]
pub struct Generation {
    counter: Arc<AtomicU64>,
}

impl Generation {
    /// Starts a new take: bumps the counter and returns the fresh token.
    pub fn begin(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Cancels whatever is live: no new token is returned, but every
    /// in-flight callback observes the mismatch and stops feeding.
    pub fn cancel(&self) {
        self.counter.fetch_add(1, Ordering::SeqCst);
    }

    fn is_current(&self, token: u64) -> bool {
        self.counter.load(Ordering::SeqCst) == token
    }
}

struct CaptureFeed {
    generation_token: u64,
    generations: Generation,
    samples: Vec<i16>,
    gate: SilenceGate,
    started_at: Instant,
    first_buffer: Option<Duration>,
    failed: Option<String>,
    /// Live-level tap enabled: RMS of each buffer, throttled, forwarded
    /// to the pill (see `LEVEL_PERIOD`) by the caller after the lock.
    level_enabled: bool,
    next_level_at: Instant,
    level_skipped: u32,
}

/// How often the level tap fires, and the throttle window it implies. The
/// pill renders ~30 levels per second; emitting every cpal buffer would
/// flood the event channel from inside the audio callback.
const LEVEL_PERIOD: Duration = Duration::from_millis(33);

/// One RMS sample forwarded to the pill's waveform. Called at most ~30
/// times a second, always outside the capture-feed mutex (the throttle
/// and RMS compute under the lock in `on_mono`; the sink runs after).
pub type LevelSink = Box<dyn Fn(f32) + Send + Sync>;

impl CaptureFeed {
    /// Callback-side feed: one mono PCM16 buffer. Subject to the silence
    /// gate and the generation token. Returns the throttled level sample
    /// to forward to the pill, if one is due — the caller invokes the
    /// sink AFTER this guard drops, so the (potentially slow) event write
    /// never runs on the realtime thread while holding the capture mutex.
    fn on_mono(&mut self, mono: &[i16]) -> Option<f32> {
        if !self.generations.is_current(self.generation_token) {
            return None;
        }
        if let Some(kept) = self.gate.feed(mono) {
            self.samples.extend_from_slice(kept);
        }
        if self.first_buffer.is_none() {
            self.first_buffer = Some(self.started_at.elapsed());
        }
        self.take_level_sample(mono)
    }

    /// The level tap: RMS normalized to 0.0..1.0, produced at most once
    /// per LEVEL_PERIOD. Throttling decisions stay pure and unit-tested
    /// via `level_due`.
    fn take_level_sample(&mut self, buffer: &[i16]) -> Option<f32> {
        if !self.level_enabled {
            return None;
        }
        if !level_due(&mut self.next_level_at, Instant::now()) {
            self.level_skipped += 1;
            return None;
        }
        Some(rms_level(buffer))
    }
}

/// Throttle gate for the level tap: true when at least LEVEL_PERIOD has
/// passed since the previous send (or when nothing was sent yet).
fn level_due(next: &mut Instant, now: Instant) -> bool {
    if now < *next {
        return false;
    }
    *next = now + LEVEL_PERIOD;
    true
}

/// RMS of one mono buffer, normalized so a full-scale sine reads ~1.0.
/// An empty buffer is silence.
fn rms_level(buffer: &[i16]) -> f32 {
    if buffer.is_empty() {
        return 0.0;
    }
    let sum: f64 = buffer.iter().map(|&s| (s as f64) * (s as f64)).sum();
    ((sum / buffer.len() as f64).sqrt() / 32767.0) as f32
}

/// Down-mixes interleaved samples of `channels` into one mono i16 sample
/// per frame. The gate and buffer see per-frame samples only.
fn downmix<T: Copy>(interleaved: &[T], channels: u16, convert: impl Fn(T) -> i64) -> Vec<i16> {
    let channels = channels.max(1) as usize;
    let frames = interleaved.len() / channels;
    let mut out = Vec::with_capacity(frames);
    for frame in interleaved.chunks(channels) {
        let sum: i64 = frame.iter().map(|&s| convert(s)).sum();
        out.push((sum / frame.len() as i64) as i16);
    }
    out
}

fn i16_convert(s: i16) -> i64 {
    s as i64
}

fn f32_convert(s: f32) -> i64 {
    (s.clamp(-1.0, 1.0) * 32767.0) as i64
}

fn u16_convert(s: u16) -> i64 {
    // u16 zero-point is 32768
    (s as i32 - 32768) as i64
}

/// A microphone take, live until finalized or dropped. Dropping the handle
/// stops the stream: cpal detaches on drop.
pub struct Recording {
    stream: Option<cpal::Stream>,
    feed: Arc<Mutex<CaptureFeed>>,
    generations: Generation,
    pub generation_token: u64,
    pub device_sample_rate: u32,
    pub device_channels: u16,
    /// When capture started (recording's own clock, not the feed's): the
    /// take-duration source for the store (#199 sub-second floor).
    started: Instant,
}

/// One enumerated input device, plus the host-default flag the picker
/// needs (the default entry is matched by name — cpal devices have no
/// identity type, only their names).
pub struct DeviceSpec {
    pub name: String,
    pub is_default: bool,
}

/// Every input device the cpal host sees, with the system default marked.
/// The device's picker name is its Display text (cpal 0.18's device
/// description carries the user-facing name; there is no separate
/// name() method).
pub fn list_input_devices() -> Vec<DeviceSpec> {
    let host = cpal::default_host();
    let default_name = host.default_input_device().map(|d| d.to_string());
    host.input_devices()
        .ok()
        .into_iter()
        .flatten()
        .map(|device| {
            let name = device.to_string();
            DeviceSpec {
                is_default: default_name.as_deref() == Some(name.as_str()),
                name,
            }
        })
        .collect()
}

/// Device resolution for `name` (None/empty = the system default). The
/// name is what the settings field stores, so a vanished device (BT
/// unplugged) errors honestly at trigger time instead of silently
/// recording on another input.
fn resolve_device(host: &cpal::Host, device_name: Option<&str>) -> Result<cpal::Device, String> {
    match device_name.map(str::trim) {
        None | Some("") => host
            .default_input_device()
            .ok_or_else(|| "no input audio device found".to_string()),
        Some(name) => host
            .input_devices()
            .ok()
            .into_iter()
            .flatten()
            .find(|d| d.to_string() == name)
            .ok_or_else(|| format!("input device {name:?} not found")),
    }
}

impl Recording {
    /// Starts capture on the chosen input device (`None`/empty = the
    /// system default), matching the device's default sample format and
    /// rate. `sink`, when present, receives throttled RMS level samples
    /// for the pill's waveform.
    pub fn start(
        generations: &Generation,
        sink: Option<LevelSink>,
        device_name: Option<&str>,
    ) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = resolve_device(&host, device_name)?;
        let config = device
            .default_input_config()
            .map_err(|e| format!("input device config unavailable: {e}"))?;
        let stream_config = config.config();
        let generation_token = generations.begin();
        let feed = Arc::new(Mutex::new(CaptureFeed {
            generation_token,
            generations: generations.clone(),
            samples: Vec::new(),
            gate: SilenceGate::default(),
            started_at: Instant::now(),
            first_buffer: None,
            failed: None,
            level_enabled: sink.is_some(),
            next_level_at: Instant::now() + LEVEL_PERIOD,
            level_skipped: 0,
        }));
        let sink_arc: Option<Arc<LevelSink>> = sink.map(Arc::new);
        let stream = match config.sample_format() {
            SampleFormat::I16 => build_stream::<i16>(
                &device,
                stream_config,
                &feed,
                sink_arc.as_ref(),
                i16_convert,
            )?,
            SampleFormat::F32 => build_stream::<f32>(
                &device,
                stream_config,
                &feed,
                sink_arc.as_ref(),
                f32_convert,
            )?,
            SampleFormat::U16 => build_stream::<u16>(
                &device,
                stream_config,
                &feed,
                sink_arc.as_ref(),
                u16_convert,
            )?,
            other => return Err(format!("unsupported input sample format {other:?}")),
        };
        stream
            .play()
            .map_err(|e| format!("could not start input stream: {e}"))?;
        Ok(Self {
            stream: Some(stream),
            feed,
            generations: generations.clone(),
            generation_token,
            device_sample_rate: stream_config.sample_rate,
            device_channels: stream_config.channels,
            started: Instant::now(),
        })
    }

    /// Time from start() to the first delivered audio buffer — the capture
    /// leg of the latency budget (measured live; see ticket #194).
    pub fn first_buffer_latency(&self) -> Option<Duration> {
        self.feed
            .lock()
            .expect("capture feed poisoned")
            .first_buffer
    }

    /// Stops capture and hands back the raw PCM16 recording. Err means the
    /// take is discarded (stream error, or the silence gate never opened)
    /// but the taken audio still comes back: the store persists the taken
    /// take audio with a discarded flag (#199).
    pub fn finalize(mut self) -> Result<FinalizedTake, Discard> {
        self.generations.cancel(); // stale callbacks stop feeding
        let stream = self.stream.take();
        drop(stream);
        let feed_state = {
            let mut guard = self.feed.lock().expect("capture feed poisoned");
            (
                guard.failed.take(),
                guard.gate.opened(),
                std::mem::take(&mut guard.samples),
                guard.first_buffer,
            )
        };
        let duration_ms = self.started.elapsed().as_millis() as u64;
        let (failed, gate_opened, samples, first_buffer) = feed_state;
        let discard = |reason: String, samples: Vec<i16>, capture_failure: bool| Discard {
            reason,
            samples,
            device_sample_rate: self.device_sample_rate,
            duration_ms,
            capture_failure,
        };
        if let Some(failed) = failed {
            return Err(discard(
                format!("capture stream error: {failed}"),
                samples,
                true,
            ));
        }
        if !gate_opened {
            return Err(discard(
                "silent take: no audible audio above the gate".to_string(),
                samples,
                false,
            ));
        }
        Ok(FinalizedTake {
            samples,
            device_sample_rate: self.device_sample_rate,
            first_buffer,
            duration_ms,
        })
    }
}

fn build_stream<T: SizedSample + Copy + 'static>(
    device: &cpal::Device,
    stream_config: cpal::StreamConfig,
    feed: &Arc<Mutex<CaptureFeed>>,
    sink: Option<&Arc<LevelSink>>,
    convert: fn(T) -> i64,
) -> Result<cpal::Stream, String> {
    let channels = stream_config.channels;
    let feed_data = Arc::clone(feed);
    let err_feed = Arc::clone(feed);
    let level_sink = sink.cloned();
    let stream = device
        .build_input_stream(
            stream_config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let mono = downmix(data, channels, convert);
                // the throttle + RMS decision run under the feed mutex;
                // the (potentially slow) sink invocation runs after the
                // guard drops — the realtime audio thread never waits on
                // an event write
                let level = feed_data
                    .lock()
                    .expect("capture feed poisoned")
                    .on_mono(&mono);
                if let (Some(level), Some(sink)) = (level, level_sink.as_ref()) {
                    sink(level);
                }
            },
            move |err: cpal::Error| {
                // stream-level failures mark the take failed without
                // poisoning the mutex; a benign overrun (routine buffer
                // xrun) records nothing — the next buffer keeps flowing
                if err.kind() == cpal::ErrorKind::Xrun {
                    return;
                }
                err_feed
                    .lock()
                    .expect("capture feed poisoned")
                    .failed
                    .get_or_insert_with(|| format!("capture stream error: {err}"));
            },
            None,
        )
        .map_err(|e| format!("could not open input stream: {e}"))?;
    Ok(stream)
}

/// A stopped take: raw PCM16 samples at the device rate, pre-normalization.
#[derive(Debug)]
pub struct FinalizedTake {
    pub samples: Vec<i16>,
    pub device_sample_rate: u32,
    /// start-to-first-buffer latency, surfaced for the latency budget
    pub first_buffer: Option<Duration>,
    /// start-to-stop total, in ms: the store's sub-second floor reads it
    /// (#193: takes under one second are never persisted).
    pub duration_ms: u64,
}

/// How long the pre-warm waits for the device's first buffer before
/// giving up (a stream that can't deliver within two seconds will not
/// serve a real take either).
const PREWARM_DEADLINE: Duration = Duration::from_millis(2000);
/// The pre-warm poll cadence: a first-buffer flag is all it watches.
const PREWARM_POLL: Duration = Duration::from_millis(10);

/// Opens a throwaway capture stream on `device_name` (None/empty = the
/// system default), waits for its first delivered buffer, then drops the
/// stream. Opening + first buffer is exactly the leg a cold Bluetooth
/// route stalls on (#189), so the next real take starts with the route
/// already up. An error means the device can't serve takes either — the
/// caller shows it; the selection persists regardless.
pub fn prewarm_route(device_name: Option<&str>) -> Result<(), String> {
    let host = cpal::default_host();
    let device = resolve_device(&host, device_name)?;
    let config = device
        .default_input_config()
        .map_err(|e| format!("input device config unavailable: {e}"))?;
    let stream_config = config.config();
    let warmed = Arc::new(AtomicBool::new(false));
    let failed: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let build = |error_slot: Arc<Mutex<Option<String>>>| -> Result<cpal::Stream, String> {
        let warmed = Arc::clone(&warmed);
        match config.sample_format() {
            SampleFormat::I16 => warm_stream::<i16>(&device, stream_config, warmed, error_slot),
            SampleFormat::F32 => warm_stream::<f32>(&device, stream_config, warmed, error_slot),
            SampleFormat::U16 => warm_stream::<u16>(&device, stream_config, warmed, error_slot),
            other => Err(format!("unsupported input sample format {other:?}")),
        }
    };
    let stream = build(Arc::clone(&failed))?;
    stream
        .play()
        .map_err(|e| format!("could not start input stream: {e}"))?;
    let deadline = Instant::now() + PREWARM_DEADLINE;
    // the reactive poll: only the first-buffer flag or a stream error
    // ends the wait early
    while Instant::now() < deadline {
        if warmed.load(Ordering::Relaxed) {
            break;
        }
        if let Some(err) = failed.lock().expect("prewarm error slot").take() {
            return Err(format!("pre-warm capture error: {err}"));
        }
        std::thread::sleep(PREWARM_POLL);
    }
    drop(stream);
    if !warmed.load(Ordering::Relaxed) {
        return Err("pre-warm timed out with no audio buffers".to_string());
    }
    Ok(())
}

/// The pre-warm stream: one typed discard callback per sample format, the
/// first non-empty buffer sets `warmed`. Split from `build_stream` because
/// the warm leg carries no gate, buffer or level feed.
fn warm_stream<T: SizedSample + Copy + 'static>(
    device: &cpal::Device,
    stream_config: cpal::StreamConfig,
    warmed: Arc<AtomicBool>,
    error_slot: Arc<Mutex<Option<String>>>,
) -> Result<cpal::Stream, String> {
    device
        .build_input_stream(
            stream_config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                if !data.is_empty() {
                    warmed.store(true, Ordering::Relaxed);
                }
            },
            move |err: cpal::Error| {
                *error_slot.lock().expect("prewarm error slot poisoned") = Some(err.to_string());
            },
            None,
        )
        .map_err(|e| format!("could not open input stream: {e}"))
}

#[derive(Debug)]
pub struct Discard {
    pub reason: String,
    /// The taken audio (possibly empty): storage is unconditional now, so
    /// the store persists it (#199).
    pub samples: Vec<i16>,
    pub device_sample_rate: u32,
    pub duration_ms: u64,
    /// The recording route itself broke mid-take (stream error), distinct
    /// from a gate-closed silent take: a capture failure is a visible
    /// error at the pill, silence stays the quiet discard it is.
    pub capture_failure: bool,
}

#[cfg(test)]
impl Recording {
    /// A stream-less recording for store-leg tests: pre-filled samples at
    /// a device rate, its start clock aged back so finalize reports the
    /// test's duration. The gate stays closed, so finalize hands the
    /// samples back through the Discard arm — the same arm a cancel-slash
    /// supersede rides when the gate never opened.
    pub(crate) fn detached(samples: Vec<i16>, sample_rate: u32, age: Duration) -> Self {
        Self {
            stream: None,
            feed: Arc::new(Mutex::new(CaptureFeed {
                generation_token: 0,
                generations: Generation::default(),
                samples,
                gate: SilenceGate::default(),
                started_at: Instant::now(),
                first_buffer: None,
                failed: None,
                level_enabled: false,
                next_level_at: Instant::now(),
                level_skipped: 0,
            })),
            generations: Generation::default(),
            generation_token: 0,
            device_sample_rate: sample_rate,
            device_channels: 1,
            started: Instant::now() - age,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_device_name_resolves_to_an_honest_error() {
        // the device picker stores names; a name that no longer exists
        // (BT unplugged mid-run) errors at trigger time instead of
        // silently recording on another input
        let host = cpal::default_host();
        let err = resolve_device(&host, Some("no-such-microphone-name-exists-xyz")).unwrap_err();
        assert!(err.contains("no-such-microphone-name-exists-xyz"), "{err}");
    }

    #[test]
    fn empty_device_names_mean_the_system_default() {
        // None and "" both route to the default device: the settings
        // field's empty value is the system default, and its Some("")
        // form must not fall through to a name search
        let host = cpal::default_host();
        let default = host.default_input_device();
        match default {
            Some(d) => {
                let expected = d.to_string();
                let resolved = resolve_device(&host, None).unwrap();
                assert_eq!(resolved.to_string(), expected);
                let resolved = resolve_device(&host, Some("")).unwrap();
                assert_eq!(resolved.to_string(), expected);
            }
            None => {
                assert!(resolve_device(&host, None).is_err());
            }
        }
    }

    #[test]
    fn device_listing_marks_the_default_by_name() {
        // best-effort: when the host's default device's description text
        // also appears in the enumeration, that entry carries the marker;
        // hosts whose default is a pseudo device (ALSA's "Default Audio
        // Device") enumerate nothing with that name, and then no entry is
        // marked — the picker's empty value is the default in both cases.
        if let Some(default_name) = cpal::default_host()
            .default_input_device()
            .map(|d| d.to_string())
            .filter(|name| !name.is_empty())
        {
            let devices = list_input_devices();
            match devices.iter().position(|d| d.name == default_name) {
                Some(index) => assert!(devices[index].is_default),
                None => assert!(devices.iter().all(|d| !d.is_default)),
            }
        }
    }

    #[test]
    fn begin_bumps_and_cancel_invalidates() {
        let gens = Generation::default();
        let t1 = gens.begin();
        assert!(gens.is_current(t1));
        let t2 = gens.begin();
        assert!(!gens.is_current(t1), "new take supersedes the old token");
        assert!(gens.is_current(t2));
        gens.cancel();
        assert!(!gens.is_current(t2), "cancel invalidates the live token");
    }

    #[test]
    fn downmix_averages_interleaved_frames_to_mono() {
        const CH: u16 = 2;
        let stereo = vec![10i16, 20, 100, 200];
        assert_eq!(downmix(&stereo, CH, i16_convert), vec![15, 150]);
    }

    #[test]
    fn downmix_treats_empty_input_as_empty() {
        assert!(downmix::<i16>(&[], 2, i16_convert).is_empty());
    }

    #[test]
    fn downmix_handles_odd_tail_gracefully() {
        // a dangling channel sample forms a one-sample frame
        assert_eq!(downmix(&[10i16, 20, 30], 2, i16_convert), vec![15, 30]);
    }

    #[test]
    fn rms_level_spans_silence_to_full_scale() {
        assert_eq!(rms_level(&[]), 0.0, "empty buffer is silence");
        assert_eq!(rms_level(&[0, 0, 0]), 0.0);
        // full-scale square wave: RMS == amplitude
        let level = rms_level(&[32767i16; 16]);
        assert!(
            (level - 1.0).abs() < 0.001,
            "full-scale reads ~1.0: {level}"
        );
        let half = rms_level(&[16383i16; 16]);
        assert!((half - 0.5).abs() < 0.001, "half-scale reads ~0.5: {half}");
    }

    #[test]
    fn level_tap_throttles_to_one_per_period() {
        let start = Instant::now();
        let mut next = start;
        // two immediate calls: only the first fires; the second is inside
        // the window
        assert!(level_due(&mut next, start));
        assert!(!level_due(&mut next, start + LEVEL_PERIOD / 2));
        // past the window it fires again
        assert!(level_due(&mut next, start + LEVEL_PERIOD * 2));
    }

    #[test]
    fn feed_without_level_tap_emits_nothing() {
        let gens = Generation::default();
        let mut feed = CaptureFeed {
            generation_token: gens.begin(),
            generations: gens,
            samples: Vec::new(),
            gate: SilenceGate::default(),
            started_at: Instant::now(),
            first_buffer: None,
            failed: None,
            level_enabled: false,
            next_level_at: Instant::now(),
            level_skipped: 0,
        };
        // must not panic, must not produce a sample
        assert!(feed.on_mono(&[100i16; 64]).is_none());
        assert!(feed.first_buffer.is_some());
    }

    #[test]
    fn on_mono_throttles_level_samples() {
        let gens = Generation::default();
        let mut feed = CaptureFeed {
            generation_token: gens.begin(),
            generations: gens,
            samples: Vec::new(),
            gate: SilenceGate::default(),
            started_at: Instant::now(),
            first_buffer: None,
            failed: None,
            level_enabled: true,
            next_level_at: Instant::now(),
            level_skipped: 0,
        };
        // first call within the window: no sample (the pre-advanced
        // next_level_at), then past the window one sample comes through
        feed.next_level_at = Instant::now() - LEVEL_PERIOD;
        assert!(feed.on_mono(&[100i16; 64]).is_some());
        assert!(feed.on_mono(&[100i16; 64]).is_none(), "inside the window");
        feed.next_level_at = Instant::now() - LEVEL_PERIOD;
        assert!(feed.on_mono(&[100i16; 64]).is_some(), "past the window");
    }

    #[test]
    fn conversion_covers_i16_f32_u16() {
        assert_eq!(downmix(&[100i16, -100], 1, i16_convert), vec![100, -100]);
        assert_eq!(
            downmix(&[0.5f32, -1.5], 1, f32_convert),
            vec![16383, -32767]
        );
        // u16 zero-point 32768 maps to silence, max maps to +32767
        assert_eq!(downmix(&[32768u16, 65535], 1, u16_convert), vec![0, 32767]);
    }
}
