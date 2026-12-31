//! Free-flow dictation (spec #193): mic capture → normalize to 16 kHz mono
//! PCM16 WAV → upload through the dictation transport → polished transcript.
//!
//! This slice is the capture-to-text tracer bullet (#194): a dev-invoked
//! start/stop pair, no hotkey, no pill, no paste. The endpoint comes from
//! the environment for now — product settings land with the settings slice,
//! and until then the trigger errors honestly with "endpoint not
//! configured" (decision #187: the app never calls anywhere unconfigured).

pub mod capture;
pub mod cleanup;
pub mod context;
pub mod gate;
pub mod resample;
pub mod session;
pub mod stage;
pub mod store;
pub mod transport;
pub mod wav;

use std::time::Instant;

use tauri::{Manager, State};

use crate::dictation::capture::{Discard, Generation, Recording};
use crate::dictation::store::{DictationEntry, DictationStore, TakeRecord};
use crate::dictation::transport::{DictationTransport, HttpTransport};
use crate::dictation::wav::{PCM16_SAMPLE_RATE, encode_wav_pcm16};

/// Env var holding the dictation server root for the dev trigger, e.g.
/// `http://192.168.1.20:11435`. The settings field is the product surface
/// (empty default, decision #187); this env stays as the dev/e2e override
/// and kicks in only while the settings URL is empty.
pub const ENDPOINT_ENV: &str = "RIPCUT_DICTATION_ENDPOINT";

/// The first-run state's message (decision #187): shown by the pill for a
/// dictation trigger with nothing configured, and never followed by a
/// network call.
pub const UNCONFIGURED: &str =
    "dictation is not configured — set the dictation server URL in RipCut settings";

pub struct DictationState {
    generations: Generation,
    recording: std::sync::Mutex<Option<Recording>>,
    /// The persisted dictation store (last-dictation slot, ticket #195).
    /// `None` keeps the slot in memory only — shots mode never persists.
    store: std::sync::Mutex<Option<DictationStore>>,
}

impl Default for DictationState {
    fn default() -> Self {
        Self {
            generations: Generation::default(),
            recording: std::sync::Mutex::new(None),
            store: std::sync::Mutex::new(None),
        }
    }
}

impl DictationState {
    /// Attaches the persisted store, or keeps the slot memory-only when
    /// the caller resolved no path (shots mode, or a data-dir resolution
    /// failure the caller already surfaced). Never writes to a guessed
    /// relative path: no path means no disk writes.
    pub fn init_store(&self, path: Option<std::path::PathBuf>) {
        if let Some(path) = path {
            *self.store.lock().expect("dictation state poisoned") = Some(DictationStore::new(path));
        }
    }

    /// Test wiring of the store: the deterministic-keyed constructor, so
    /// state-level tests share the seeded file's key.
    #[cfg(test)]
    pub(crate) fn init_store_for_tests(&self, path: Option<std::path::PathBuf>) {
        if let Some(path) = path {
            *self.store.lock().expect("dictation state poisoned") =
                Some(DictationStore::for_tests(path));
        }
    }

    /// The store-level record: the entry comes back so the caller can log
    /// or react; `None` means shots mode kept the take memory-only.
    fn record_take(&self, take: TakeRecord) -> Option<DictationEntry> {
        let mut store = self.store.lock().expect("dictation state poisoned");
        if let Some(store) = store.as_mut() {
            store.record_take(take)
        } else {
            log::info!("dictation slot kept in memory only (no store attached)");
            None
        }
    }

    /// A discarded take (the cancel gesture, a failed or empty capture):
    /// every take lands in the store as a flagged entry — one storage
    /// path, no toggle, no floor. `note` carries the reason the
    /// Show-Discarded read (#200) can display.
    fn record_discarded(&self, duration_ms: u64, samples: &[i16], rate: u32, note: String) {
        self.record_take(TakeRecord {
            text: String::new(),
            raw: None,
            chain: None,
            flow: None,
            created_ms: now_ms(),
            duration_ms,
            wav: Some(normalized_audio(samples, rate)),
            discarded: true,
            note: Some(note),
        });
    }

    /// The last-dictation slot's text — the resend read surface (#198):
    /// the hotkey and the tray entry deliver this through the dictation
    /// paste plan. `None` is the empty slot (no take yet).
    pub fn last_text(&self) -> Option<String> {
        let mut store = self.store.lock().expect("dictation state poisoned");
        store.as_mut().and_then(|s| s.last()).map(|e| e.text)
    }

    /// Whether a last-dictation slot exists — the tray entry's
    /// enable-state fact (#198). Same lazy read as `last()`; a
    /// saved-discarded head never counts (no transcript to resend).
    pub fn has_last(&self) -> bool {
        let mut store = self.store.lock().expect("dictation state poisoned");
        store.as_mut().and_then(|s| s.last()).is_some()
    }

    /// The panel's read surface (#200): every entry, oldest first — the
    /// frontend owns the Show-Discarded filter and the day grouping.
    pub fn history(&self) -> Vec<DictationEntry> {
        let mut store = self.store.lock().expect("dictation state poisoned");
        store.as_mut().map(|s| s.history()).unwrap_or_default()
    }

    /// The panel's delete: the entry row and its audio file, then the tray
    /// resend seam re-reads `has_last` from this state (the store-drain
    /// sync lives with the caller). Returns (removed, audio files that
    /// refused deletion); removed=false = id already gone.
    pub fn delete_entry(&self, id: u64) -> (bool, usize) {
        let mut store = self.store.lock().expect("dictation state poisoned");
        match store.as_mut() {
            Some(s) => s.delete_entry(id).map_or((false, 0), |(_, f)| (true, f)),
            None => (false, 0),
        }
    }

    /// The panel's clear-all: every entry and every audio artifact,
    /// (rows, audio files that refused deletion).
    pub fn clear_all(&self) -> (usize, usize) {
        let mut store = self.store.lock().expect("dictation state poisoned");
        store.as_mut().map(|s| s.clear_all()).unwrap_or((0, 0))
    }

    /// Re-transcribe (#200): the saved audio file re-runs the transport;
    /// the entry's text is replaced in place. A configured cleanup pass
    /// runs after the upload — same fallback contract as a live take.
    /// Refusal (no entry / no
    /// audio / toctou file-gone) is `Err` — the panel renders the failure
    /// on the item; there is no retry loop: one click is one attempt.
    pub async fn retranscribe(
        &self,
        transport: &dyn DictationTransport,
        cleanup: &Option<cleanup::CleanupConfig>,
        id: u64,
    ) -> Result<String, String> {
        // one context snapshot for both the wire and the redo receipt,
        // taken from the entry's own chain receipt: the redo speaks for
        // the app the take was spoken in (#230), never the click target —
        // and wire and receipt therefore cannot disagree
        let (wav, ctx) = {
            let mut store = self.store.lock().expect("dictation state poisoned");
            let store = store.as_mut().ok_or("no dictation store attached")?;
            let chain = store.chain_of(id);
            let wire = context::wire_from_receipt(chain.as_deref());
            (store.saved_audio(id).map_err(|e| e.to_string())?, wire)
        };
        // the redo is its own pipeline run: its own trace id, replacing the
        // entry's (the entry's flow then names the run its text came from)
        let flow = transport::new_flow_id();
        log::info!("retranscribe: entry={id}, flow={flow}");
        let upload = transport
            .transcribe_with_flow(wav, ctx.clone(), &flow)
            .await
            .map_err(|e| e.to_string());
        match upload {
            Ok(text) => {
                let (text, _) = apply_cleanup(cleanup.clone(), text, &flow).await;
                self.after_retranscribe(id, text, ctx, flow)
            }
            Err(e) => Err(e),
        }
    }

    /// The success tail (factored for the transport error to fall straight
    /// through): the entry is reworded and its chain receipt names the
    /// redo — the receipt must describe the text it sits on, carrying the
    /// same context snapshot the redo sent (#230; the replayed receipt's
    /// app survives the redo — none stays none).
    fn after_retranscribe(
        &self,
        id: u64,
        text: String,
        ctx: Option<String>,
        flow: String,
    ) -> Result<String, String> {
        let receipt = format!("pipeline:redone;{}", context::ctx_receipt(ctx.as_deref()));
        let mut store = self.store.lock().expect("dictation state poisoned");
        match store
            .as_mut()
            .and_then(|s| s.update_transcript(id, text.clone(), Some(receipt), Some(flow)))
        {
            Some(_) => Ok(text),
            // the entry vanished while the upload ran (another mutation
            // won the race): the transcript is dropped honestly
            None => Err(format!("entry {id} left the store while re-transcribing")),
        }
    }
}

/// Pure endpoint pick so the precedence is testable without touching the
/// process environment: the settings URL wins whenever it is set; the env
/// var (dev/e2e scripts) is the fallback; nothing configured is the
/// first-run error that never reaches the network.
fn pick_endpoint(settings_endpoint: &str, env: Option<String>) -> Result<String, String> {
    let from_settings = settings_endpoint.trim();
    if !from_settings.is_empty() {
        return Ok(from_settings.to_string());
    }
    validate_endpoint(env)
}

/// The resolved endpoint for the running app: the settings field first,
/// the env override second, the first-run error last.
pub fn resolve_endpoint(app: &tauri::AppHandle) -> Result<String, String> {
    let settings: tauri::State<crate::settings::SettingsCell> = app.state();
    pick_endpoint(
        &settings.with(|s| s.dictation_endpoint.to_string()),
        std::env::var(ENDPOINT_ENV).ok(),
    )
}

/// Pure endpoint check so configuration is testable without touching the
/// process environment (env mutation is unsafe under edition 2024).
fn validate_endpoint(value: Option<String>) -> Result<String, String> {
    value
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| UNCONFIGURED.to_string())
}

// ——— the settings-seam commands (slice #201) ———

/// One input device as the picker consumes it. `name` is the cpal device
/// name (empty for the system default, which the picker selects by
/// default); `is_default` marks the host's default input.
#[derive(serde::Serialize)]
pub struct DeviceOption {
    pub name: String,
    pub is_default: bool,
}

/// The picker's list: every cpal input device plus the system default.
#[tauri::command]
pub fn dictation_list_devices() -> Vec<DeviceOption> {
    capture::list_input_devices()
        .into_iter()
        .map(|device| DeviceOption {
            name: device.name,
            is_default: device.is_default,
        })
        .collect()
}

/// Pre-warms the capture route for `device` (None = system default): a
/// short throwaway stream that opens the device and waits for its first
/// buffer, so the next real take skips the cold-BT stall (#189). Runs on
/// the async runtime (spawn_blocking — the bounded poll would otherwise
/// hold the main thread for up to two seconds on a failing device pick).
/// The selection path calls this on every change; a device that fails to
/// warm reports the error and leaves the selection as-is.
#[tauri::command]
pub async fn dictation_prewarm(device: Option<String>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || capture::prewarm_route(device.as_deref()))
        .await
        .map_err(|e| format!("dictation pre-warm task failed: {e:?}"))?
}

/// The test-connection seam behind the settings button: GET /health (STT
/// state) and GET /models (the proxy's model list) against the endpoint
/// the page hands over. Never fired for an empty URL — the frontend
/// guards it and this command errors honestly if it ever arrives.
#[derive(serde::Serialize)]
pub struct TestConnection {
    pub ok: bool,
    pub ready: Option<bool>,
    pub model: Option<String>,
    pub models: Vec<String>,
    pub error: Option<String>,
}

#[tauri::command]
pub async fn dictation_test_connection(endpoint: String) -> Result<TestConnection, String> {
    if endpoint.trim().is_empty() {
        return Ok(TestConnection {
            ok: false,
            ready: None,
            model: None,
            models: Vec::new(),
            error: Some(UNCONFIGURED.to_string()),
        });
    }
    match transport::test_connection(&endpoint).await {
        Ok(r) => Ok(TestConnection {
            ok: true,
            ready: r.health.ready,
            model: r.health.model,
            models: r.models,
            error: None,
        }),
        Err(e) => Ok(TestConnection {
            ok: false,
            ready: None,
            model: None,
            models: Vec::new(),
            error: Some(e.to_string()),
        }),
    }
}

/// The cleanup probe behind its own settings button: GET
/// `<base>/models` against the cleanup server (an OpenAI-compatible
/// base). Never fired for an empty URL — the frontend guards it and
/// this command reports the same honest refusal if it arrives.
#[derive(serde::Serialize)]
pub struct CleanupTestConnection {
    pub ok: bool,
    pub models: Vec<String>,
    pub error: Option<String>,
}

#[tauri::command]
pub async fn dictation_cleanup_test_connection(
    endpoint: String,
) -> Result<CleanupTestConnection, String> {
    if endpoint.trim().is_empty() {
        return Ok(CleanupTestConnection {
            ok: false,
            models: Vec::new(),
            error: Some(
                "cleanup is not configured — set the cleanup server URL in RipCut settings"
                    .to_string(),
            ),
        });
    }
    let probe = cleanup::probe_cleanup_server(endpoint.trim()).await;
    Ok(CleanupTestConnection {
        ok: probe.error.is_none(),
        models: probe.models,
        error: probe.error,
    })
}

impl DictationState {
    /// Starts a microphone take on the chosen input device (`None`/empty
    /// = system default). Any take already in progress is
    /// superseded: its generation token goes stale, its callbacks stop
    /// feeding, and its audio is dropped (generation-token start safety,
    /// spec #193). `sink`, when present, receives throttled RMS level
    /// samples for the pill's waveform.
    pub fn start_take(
        &self,
        sink: Option<capture::LevelSink>,
        device: Option<String>,
    ) -> Result<u64, String> {
        let mut live = self.recording.lock().expect("dictation state poisoned");
        // dropping the previous Recording stops its stream; the superseded
        // take's audio lands in the store flagged, never
        // vanishing
        if let Some(recording) = live.take() {
            log::info!("dictation: superseding an in-progress take");
            self.record_superseded(recording);
        }
        let recording = Recording::start(&self.generations, sink, device.as_deref())
            .map_err(|e| format!("dictation capture failed to start: {e}"))?;
        let token = recording.generation_token;
        *live = Some(recording);
        Ok(token)
    }

    /// A superseded take's store leg: the same shape a cancel gesture
    /// gets. `finalize` stops the stream and cancels the stale generation
    /// token; the take is already out of the live slot, so the recording
    /// lock only covered the slot mutation.
    fn record_superseded(&self, recording: Recording) {
        self.store_discard_leg(recording, "superseded by a new take");
    }

    /// Stops the live take, normalizes it, and — when the silence gate
    /// opened — uploads it. Returns the take's outcome (transcript, or
    /// discard with reason). Transcription is async: no state lock is
    /// held across the await (decision #185: once transcription starts
    /// it runs to completion).
    pub async fn stop_take(
        &self,
        transport: &dyn DictationTransport,
        cleanup: &Option<cleanup::CleanupConfig>,
    ) -> Result<TakeOutcome, String> {
        let recording = self
            .recording
            .lock()
            .expect("dictation state poisoned")
            .take()
            .ok_or_else(|| "no dictation take in progress".to_string())?;
        transcribe_taken(self, transport, cleanup, recording).await
    }

    /// The lenient stop (the hotkey-watchdog side of the race with the
    /// user's release): ending a take that already ended a heartbeat
    /// earlier is a no-op, not an error the user sees.
    pub async fn stop_take_if_any(
        &self,
        transport: &dyn DictationTransport,
        cleanup: &Option<cleanup::CleanupConfig>,
    ) -> Result<TakeOutcome, String> {
        let recording = self
            .recording
            .lock()
            .expect("dictation state poisoned")
            .take();
        match recording {
            Some(recording) => transcribe_taken(self, transport, cleanup, recording).await,
            None => {
                log::info!("dictation: stop with no live take (already ended)");
                Ok(TakeOutcome::Discarded {
                    reason: "no live take".to_string(),
                    capture_failure: false,
                })
            }
        }
    }

    /// The 5-minute auto-stop's stop: ends only the take `token` started.
    /// The decision and the take happen under one lock, so a cancel or a
    /// superseding start landing between them can never hand back the
    /// wrong (newer) take — the stale watchdog finds nothing and leaves
    /// the newer take alone. None in every "not mine" case.
    pub async fn stop_take_if_token(
        &self,
        transport: &dyn DictationTransport,
        cleanup: &Option<cleanup::CleanupConfig>,
        token: u64,
    ) -> Result<TakeOutcome, String> {
        let recording = self.take_if_token(token);
        match recording {
            Some(recording) => transcribe_taken(self, transport, cleanup, recording).await,
            None => {
                log::info!("dictation: auto-stop skipped (take already ended or superseded)");
                Ok(TakeOutcome::Discarded {
                    reason: "no live take".to_string(),
                    capture_failure: false,
                })
            }
        }
    }

    /// Atomically takes the live recording only when its generation token
    /// still matches; the lock spans the decision and the take.
    fn take_if_token(&self, token: u64) -> Option<Recording> {
        let mut live = self.recording.lock().expect("dictation state poisoned");
        match live.as_ref() {
            Some(r) if r.generation_token == token => live.take(),
            _ => None,
        }
    }

    /// Whether a take is currently recording.
    pub fn is_recording(&self) -> bool {
        self.recording
            .lock()
            .expect("dictation state poisoned")
            .is_some()
    }

    /// The live take's generation token, if one is recording. The stage
    /// emits consult it so a late result from an ended take can never
    /// paint over the pill a newer take owns (#201 review).
    pub fn live_token(&self) -> Option<u64> {
        self.recording
            .lock()
            .expect("dictation state poisoned")
            .as_ref()
            .map(|r| r.generation_token)
    }

    /// Whether the live take is still the one `token` started: the
    /// 5-minute auto-stop watchdog consults it so a superseded or finished
    /// take's timer is a no-op.
    fn live_take_is(&self, token: u64) -> bool {
        let live = self.recording.lock().expect("dictation state poisoned");
        matches!(&*live, Some(r) if r.generation_token == token)
    }

    /// Discards the live take without uploading: the generation increment
    /// starves any in-flight capture callback. The taken audio is stored
    /// as a flagged entry, so the panel's Show Discarded surfaces it.
    pub fn cancel_take(&self) {
        let mut live = self.recording.lock().expect("dictation state poisoned");
        self.generations.cancel();
        if let Some(recording) = live.take() {
            drop(live);
            self.store_discard_leg(recording, "discard gesture");
        }
    }

    /// The store leg every discarded-but-taken take shares (cancel
    /// gesture, supersede, failed or empty capture): the taken audio goes
    /// through `record_discarded`. The note is the reason the
    /// Show-Discarded row can display.
    fn store_discard_leg(&self, recording: Recording, note: &str) {
        let (duration_ms, samples, rate) = match recording.finalize() {
            Ok(take) => (take.duration_ms, take.samples, take.device_sample_rate),
            Err(Discard {
                samples,
                device_sample_rate,
                duration_ms,
                ..
            }) => (duration_ms, samples, device_sample_rate),
        };
        self.record_discarded(duration_ms, &samples, rate, note.to_string());
    }
}

/// Dev/invoke trigger #1: start capture. Invoke via the devtools console.
#[tauri::command]
pub fn dictate_start(
    app: tauri::AppHandle<tauri::Wry>,
    state: State<'_, DictationState>,
) -> Result<(), String> {
    // endpoint is validated up front so a misconfigured trigger fails at
    // start, before the user speaks
    let _ = resolve_endpoint(&app)?;
    state.start_take(None, None).map(|_| ())
}

/// Dev/invoke trigger #2: stop capture, upload, and deliver the polished
/// transcript into the focused app (ticket #195): the take becomes the
/// last-dictation slot, then the dictation paste plan runs. The take's
/// outcome (discard reason included) is the command's `None`/`Some` read;
#[tauri::command]
pub async fn dictate_stop(
    app: tauri::AppHandle<tauri::Wry>,
    state: State<'_, DictationState>,
) -> Result<Option<String>, String> {
    stop_take_and_deliver(&app, &state)
        .await
        .map(|outcome| match outcome {
            TakeOutcome::Delivered(text) => Some(text),
            TakeOutcome::Discarded { .. } => None,
        })
}

/// The take's end state short of a hard error: the transcript delivered
/// into focus, or a discard that never delivered — with its reason for
/// the pill and the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakeOutcome {
    Delivered(String),
    Discarded {
        reason: String,
        capture_failure: bool,
    },
}

/// Finalizes an already-taken recording and uploads it: normalization,
/// wav encode, transport upload. Returns the take's outcome: a delivered
/// transcript, or a discard whose reason reaches the pill (a capture
/// stream error renders as an error, a silent take stays the quiet
/// discard; the reason rides both). Upload failures stay `Err` — the
/// executor's error/unavailable stages own those. A configured cleanup
/// pass runs after the upload resolves; its raw input and its receipt
/// land in the store entry.
async fn transcribe_taken(
    state: &DictationState,
    transport: &dyn DictationTransport,
    cleanup: &Option<cleanup::CleanupConfig>,
    recording: Recording,
) -> Result<TakeOutcome, String> {
    match recording.finalize() {
        Ok(take) => {
            let duration_ms = take.duration_ms;
            // kept for the failure leg: an upload error is a failed take —
            // its audio is already in hand, so store it flagged rather
            // than lose the take with no record (#199)
            let failure_leg = (take.samples.clone(), take.device_sample_rate);
            // the context probe happens once, at take-finalize: the wire
            // field and the store receipt name the same app (#230)
            let ctx = context::transcription_context();
            let receipt = context::ctx_receipt(ctx.as_deref());
            let flow = transport::new_flow_id();
            log::info!("dictation take: flow={flow}");
            let (wav, upload) = transcribe_prepared(transport, take, ctx, &flow);
            let text = upload.await.map_err(|e| {
                state.record_discarded(
                    duration_ms,
                    &failure_leg.0,
                    failure_leg.1,
                    format!("upload failed: {e}"),
                );
                e
            })?;
            let (text, raw) = apply_cleanup(cleanup.clone(), text, &flow).await;
            // the chain receipt names the cleanup leg so the panel's
            // audit trail says what polished the text (a pass that never
            // ran appends nothing — the pre-cleanup receipt stands)
            let chain = match (&raw, &cleanup) {
                (Some(_), Some(config)) => {
                    format!(
                        "pipeline:gate=open,cleanup={};{receipt}",
                        if config.model.is_empty() {
                            "server-default"
                        } else {
                            &config.model
                        }
                    )
                }
                _ => format!("pipeline:gate=open;{receipt}"),
            };
            // the completed take lands in the store with its own audio:
            // the Re-transcribe input (#199/#200)
            state.record_take(TakeRecord {
                text: text.clone(),
                raw,
                chain: Some(chain),
                flow: Some(flow),
                created_ms: now_ms(),
                duration_ms,
                wav: Some(wav),
                discarded: false,
                note: None,
            });
            Ok(TakeOutcome::Delivered(text))
        }
        Err(Discard {
            reason,
            samples,
            device_sample_rate,
            duration_ms,
            capture_failure,
        }) => {
            log::info!("dictation take discarded: {reason}");
            state.record_discarded(duration_ms, &samples, device_sample_rate, reason.clone());
            Ok(TakeOutcome::Discarded {
                reason,
                capture_failure,
            })
        }
    }
}

/// The store's WAV bytes for a taken take: the 16 kHz mono encode the
/// upload path uses, so the persisted audio is directly re-transcribable.
fn normalized_audio(samples: &[i16], device_rate: u32) -> Vec<u8> {
    encode_wav_pcm16(
        &resample::resample_to_16k(samples, device_rate),
        PCM16_SAMPLE_RATE,
    )
}

/// The one upload → slot → delivery tail the three stop paths share. The
/// slot was recorded in `transcribe_taken` (with the take's audio); the
/// delivery itself is fully synchronous and long (clipboard open + the
/// platform inject paths block, macOS up to a 4 s focus handoff): it runs
/// on a blocking runtime worker (`spawn_blocking`), never as a raw thread
/// whose join parks an async worker, and never across an await.
async fn deliver_transcript(
    app: &tauri::AppHandle<tauri::Wry>,
    _state: &DictationState,
    text: String,
) -> Result<String, String> {
    crate::tray_resend_available(app);
    let delivery = app.clone();
    let delivered_text = text.clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::paste::run_dictation_delivery(&delivery, delivered_text);
    })
    .await
    .map_err(|e| format!("dictation delivery task failed: {e:?}"))?;
    Ok(text)
}

async fn finish_take_and_deliver(
    app: &tauri::AppHandle<tauri::Wry>,
    state: &DictationState,
    outcome: TakeOutcome,
) -> Result<TakeOutcome, String> {
    match outcome {
        TakeOutcome::Delivered(text) => {
            deliver_transcript(app, state, text.clone()).await?;
            Ok(TakeOutcome::Delivered(text))
        }
        discard @ TakeOutcome::Discarded { .. } => Ok(discard),
    }
}

/// The transport is built per take from the live settings (settings URL
/// first, env fallback): a settings change applies on the very next take
/// without a restart. The remembered model rides along the same way.
pub fn prepare_transport(app: &tauri::AppHandle<tauri::Wry>) -> Result<HttpTransport, String> {
    let endpoint = resolve_endpoint(app)?;
    let model = {
        let settings: tauri::State<crate::settings::SettingsCell> = app.state();
        settings.with(|s| s.dictation_model.clone())
    };
    HttpTransport::with_model(&endpoint, &model).map_err(|e| e.to_string())
}

/// The cleanup pass's per-take config, resolved the same way the
/// transport is: `None` while the settings URL is empty — the pass
/// never runs and the transcript stands as final.
pub fn prepare_cleanup(app: &tauri::AppHandle<tauri::Wry>) -> Option<cleanup::CleanupConfig> {
    let settings: tauri::State<crate::settings::SettingsCell> = app.state();
    settings.with(|s| {
        cleanup::CleanupConfig::from_settings(
            &s.dictation_cleanup_endpoint,
            &s.dictation_cleanup_model,
            &s.dictation_cleanup_prompt,
            &s.dictation_custom_names,
            &s.dictation_custom_dictionary,
        )
    })
}

/// One transcript's configured cleanup: runs the pass when one is
/// configured and lands the cleaned text, or keeps the transcript when
/// the pass is off or failed. Returns (final, raw) — `raw` is the
/// pre-cleanup transcript, kept only when the pass actually ran, as the
/// store entry's raw view.
async fn apply_cleanup(
    config: Option<cleanup::CleanupConfig>,
    transcript: String,
    flow: &str,
) -> (String, Option<String>) {
    match config {
        Some(config) => match cleanup::cleanup_transcript(&config, &transcript, flow).await {
            Some(cleaned) => (cleaned, Some(transcript)),
            None => (transcript, None),
        },
        None => (transcript, None),
    }
}

/// The take-ending paths, distinguished by who may end the live take:
/// - `stop_take_and_deliver` (the dev command): strict — stopping with no
///   take live errors, so a mis-scripted trigger fails loudly.
/// - `release_take_and_deliver` (the hotkey release): lenient — the
///   release can lose a race to the cancel gesture or the auto-stop, and
///   a release with nothing live is a no-op, not an error at the user.
/// - `auto_stop_take_and_deliver` (the 5-min watchdog): token-checked —
///   it ends only the take its token started, never a newer one.
pub async fn stop_take_and_deliver(
    app: &tauri::AppHandle<tauri::Wry>,
    state: &DictationState,
) -> Result<TakeOutcome, String> {
    let transport = prepare_transport(app)?;
    let cleanup = prepare_cleanup(app);
    let text = state.stop_take(&transport, &cleanup).await?;
    finish_take_and_deliver(app, state, text).await
}

pub async fn release_take_and_deliver(
    app: &tauri::AppHandle<tauri::Wry>,
    state: &DictationState,
) -> Result<TakeOutcome, String> {
    let transport = prepare_transport(app)?;
    let cleanup = prepare_cleanup(app);
    let outcome = state.stop_take_if_any(&transport, &cleanup).await?;
    finish_take_and_deliver(app, state, outcome).await
}

pub async fn auto_stop_take_and_deliver(
    app: &tauri::AppHandle<tauri::Wry>,
    state: &DictationState,
    token: u64,
) -> Result<TakeOutcome, String> {
    let transport = prepare_transport(app)?;
    let cleanup = prepare_cleanup(app);
    let outcome = state
        .stop_take_if_token(&transport, &cleanup, token)
        .await?;
    finish_take_and_deliver(app, state, outcome).await
}

/// The 5-minute auto-stop (spec #193): the release never arrived, so the
/// take ends as if it had — stop, transcribe, deliver, and paint the
/// take's terminal stage across the same seam every other stop path uses
/// (the pill dismisses, the panel reloads).
pub async fn auto_stop(app: &tauri::AppHandle<tauri::Wry>, token: u64) -> Result<(), String> {
    let state = app.state::<DictationState>();
    if !state.live_take_is(token) {
        return Ok(());
    }
    log::info!("dictation auto-stop: 5 minutes elapsed without release");
    let outcome = auto_stop_take_and_deliver(app, &state, token).await;
    session::report_outcome(app, Some(token), outcome).await
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// ——— dev trigger #3 (e2e / ticket #195): `--dictate-dev <wav>` ———
///
/// Runs the file the way `dictate_stop` delivers a live take minus the
/// capture leg (capture and upload are already platform-verified by the
/// T1 probes): the wav goes through the real transport, the transcript
/// becomes the last-dictation slot, and the dictation paste plan
/// delivers it into whatever holds focus at the beat. `--dictate-delay
/// <ms>` lets a driver (scripts/e2e) focus the paste target first.
pub fn dev_wav_arg() -> Option<std::path::PathBuf> {
    let args: Vec<String> = std::env::args().collect();
    let idx = args.iter().position(|a| a == "--dictate-dev")?;
    match args.get(idx + 1) {
        Some(path) if !path.starts_with("--") => Some(std::path::PathBuf::from(path)),
        _ => {
            log::error!("--dictate-dev requires a wav file path argument");
            None
        }
    }
}

pub fn dev_delay_ms() -> u64 {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == "--dictate-delay")
        .and_then(|idx| args.get(idx + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(5000)
}

/// The dev-wav run itself: upload → slot → delivery. Runs on its own
/// thread (the delivery is blocking, never a runtime worker).
pub fn run_dev_wav(
    app: &tauri::AppHandle<tauri::Wry>,
    wav_path: &std::path::Path,
    delay_ms: u64,
) -> Result<(), String> {
    let endpoint = match resolve_endpoint(app) {
        Ok(endpoint) => endpoint,
        Err(e) => {
            log::error!("dev dictate: {e}");
            return Err(e);
        }
    };
    log::info!("dev dictate: endpoint={endpoint}");
    let wav = std::fs::read(wav_path).map_err(|e| format!("dev dictate read {wav_path:?}: {e}"))?;
    let state: State<'_, DictationState> = app.state();
    let delivery_start = Instant::now();
    if delay_ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
    }
    let transport = {
        let model = {
            let settings: State<'_, crate::settings::SettingsCell> = app.state();
            settings.with(|s| s.dictation_model.clone())
        };
        HttpTransport::with_model(&endpoint, &model).map_err(|e| e.to_string())?
    };
    let ctx = context::transcription_context();
    let flow = transport::new_flow_id();
    log::info!("dev dictate: flow={flow}");
    let text = tauri::async_runtime::block_on(transport.transcribe_with_flow(
        wav.clone(),
        ctx.clone(),
        &flow,
    ))
    .map_err(|e| e.to_string())?;
    log::info!(
        "dictation upload: {} µs",
        delivery_start.elapsed().as_micros()
    );
    // the take's own audio: duration from the canonical 16 kHz WAV size
    // (44-byte header, 2 bytes/sample) — dev fixtures are the canonical
    // hand-rolled encode, so no extra RIFF chunks exist to offset it
    let duration_ms = ((wav.len() as u64).saturating_sub(44) / 2) * 1000 / 16_000;
    state.record_take(TakeRecord {
        text: text.clone(),
        raw: None,
        chain: Some(format!(
            "pipeline:gate=open,source=dev-wav;{}",
            context::ctx_receipt(ctx.as_deref())
        )),
        flow: Some(flow),
        created_ms: now_ms(),
        duration_ms,
        wav: Some(wav),
        discarded: false,
        note: None,
    });
    crate::tray_resend_available(app);
    crate::paste::run_dictation_delivery(app, text.clone());
    log::info!("dev dictate delivered: {text:?}");
    Ok(())
}

fn transcribe_prepared<'a>(
    transport: &'a dyn DictationTransport,
    take: capture::FinalizedTake,
    context: Option<String>,
    flow: &'a str,
) -> (
    Vec<u8>,
    impl std::future::Future<Output = Result<String, String>> + 'a,
) {
    let resample_start = Instant::now();
    let samples = resample::resample_to_16k(&take.samples, take.device_sample_rate);
    let resample_micros = resample_start.elapsed().as_micros();
    let encode_start = Instant::now();
    let wav = encode_wav_pcm16(&samples, PCM16_SAMPLE_RATE);
    let encode_micros = encode_start.elapsed().as_micros();
    let first_buffer = take.first_buffer;
    let raw_frames = take.samples.len();
    log::info!(
        "dictation take: raw={} frames @{} Hz, first_buffer={:?}, resample={} µs, encode={} µs, wav={} bytes",
        raw_frames,
        take.device_sample_rate,
        first_buffer,
        resample_micros,
        encode_micros,
        wav.len()
    );
    let upload_start = Instant::now();
    let upload = {
        let wav = wav.clone();
        async move {
            let text = transport
                .transcribe_with_flow(wav, context, flow)
                .await
                .map_err(|e| e.to_string())?;
            log::info!(
                "dictation upload: {} µs, transcript: {:?}",
                upload_start.elapsed().as_micros(),
                text
            );
            Ok(text)
        }
    };
    (wav, upload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::transport::RecordingStubTransport;
    use crate::dictation::wav::PCM16_SAMPLE_RATE;

    #[test]
    fn redo_receipt_names_the_redo_once_and_never_compounds() {
        // one wrap per redo: the tail receipt is the whole chain, so a
        // second redo (replaying its own receipt) stays a single prefix
        let dir = tempfile::tempdir().expect("tempdir");
        let state = DictationState::default();
        state.init_store_for_tests(Some(dir.path().join("dictations.json")));
        let id = state
            .store
            .lock()
            .expect("poisoned")
            .as_mut()
            .and_then(|s| {
                s.record_take(TakeRecord {
                    text: "first".into(),
                    chain: Some("pipeline:gate=open;ctx=Code".into()),
                    duration_ms: 2000,
                    ..TakeRecord::default()
                })
            })
            .expect("entry recorded")
            .id;
        state
            .after_retranscribe(
                id,
                "new".into(),
                Some("app=Code".into()),
                "rc-test999999".into(),
            )
            .expect("first redo");
        let chain1 = state
            .store
            .lock()
            .expect("poisoned")
            .as_ref()
            .and_then(|s| s.chain_of(id))
            .expect("chain");
        assert_eq!(chain1, "pipeline:redone;ctx=Code");
        // a redo of the redo replays the same receipt shape — no stack-up
        state
            .after_retranscribe(
                id,
                "newer".into(),
                Some("app=Code".into()),
                "rc-test888888".into(),
            )
            .expect("second redo");
        let chain2 = state
            .store
            .lock()
            .expect("poisoned")
            .as_ref()
            .and_then(|s| s.chain_of(id))
            .expect("chain");
        assert_eq!(chain2, "pipeline:redone;ctx=Code");
    }

    #[test]
    fn endpoint_requires_configuration() {
        assert_eq!(validate_endpoint(None).unwrap_err(), UNCONFIGURED);
        assert_eq!(
            validate_endpoint(Some("   ".to_string())).unwrap_err(),
            validate_endpoint(None).unwrap_err()
        );
        assert_eq!(
            validate_endpoint(Some("http://127.0.0.1:11435".into())).unwrap(),
            "http://127.0.0.1:11435"
        );
    }

    #[test]
    fn settings_endpoint_wins_over_env() {
        // the product surface beats the dev override: a set settings URL
        // is the resolved endpoint even with the env var present
        assert_eq!(
            pick_endpoint(" http://settings:11435 ", Some("http://env:1".into()),).unwrap(),
            "http://settings:11435"
        );
        // empty settings fall through to the env override (dev/e2e scripts)
        assert_eq!(
            pick_endpoint("", Some("http://env:11435".into())).unwrap(),
            "http://env:11435"
        );
        // nothing anywhere is the first-run state, and its message points
        // at the settings surface, never at a network call
        assert_eq!(pick_endpoint("", None).unwrap_err(), UNCONFIGURED);
    }

    #[tokio::test]
    async fn stop_without_take_errors() {
        let state = DictationState::default();
        let stub = RecordingStubTransport::ok("x");
        assert_eq!(
            state.stop_take(&stub, &None).await.unwrap_err(),
            "no dictation take in progress"
        );
    }

    #[test]
    fn is_recording_tracks_take_state() {
        let state = DictationState::default();
        assert!(!state.is_recording());
        // without a device the start fails cleanly rather than hanging
        let _ = state.start_take(None, None);
        // recording state depends on device availability; the invariant is
        // stop always balances start
        let _ = state.recording.lock().unwrap().take();
        assert!(!state.is_recording());
    }

    #[test]
    fn prepared_take_normalizes_device_rate() {
        // 3 frames at 48 kHz become 1 sample at 16 kHz inside the WAV
        let take = capture::FinalizedTake {
            samples: vec![100, 200, 300],
            device_sample_rate: 48_000,
            first_buffer: Some(std::time::Duration::from_millis(12)),
            duration_ms: 0,
        };
        let resample_start = Instant::now();
        let samples = resample::resample_to_16k(&take.samples, take.device_sample_rate);
        let _ = resample_start.elapsed().as_micros();
        let wav = encode_wav_pcm16(&samples, PCM16_SAMPLE_RATE);
        assert_eq!(samples.len(), 1);
        assert_eq!(wav.len(), 44 + 2);
    }

    #[test]
    fn a_discarded_take_always_lands_in_the_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = DictationState::default();
        state.init_store_for_tests(Some(dir.path().join("dictations.json")));
        // one storage path: a discard stores the flagged entry
        // (empty text, the note kept) with no toggle to flip
        state.record_discarded(
            5_000,
            &[100, -100],
            16_000,
            "silent take: no audible audio above the gate".to_string(),
        );
        // store instances load lazily: a fresh reader sees the committed file
        let entries = DictationStore::for_tests(dir.path().join("dictations.json")).history();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].discarded);
        assert!(entries[0].text.is_empty());
        assert!(entries[0].audio.is_some(), "the taken audio was saved");
        assert!(
            entries[0]
                .note
                .as_deref()
                .unwrap()
                .starts_with("silent take")
        );
        // and the resend slot never sees a discard
        assert!(state.last_text().is_none());
    }

    // ——— the panel's store surface (#200) ———

    /// A state with a store holding: one audio take, one text-only take.
    /// Returns (tempdir, state) so the dir outlives the assertions.
    fn panel_state() -> (tempfile::TempDir, DictationStore, DictationState) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dictations.json");
        let mut seed = DictationStore::for_tests(std::path::PathBuf::from(&path));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let _ = seed.record_take(TakeRecord {
            wav: Some(encode_wav_pcm16(&[100, -100], PCM16_SAMPLE_RATE)),
            ..take_record("with audio", now)
        });
        let _ = seed.record_take(take_record("text only", now));
        let state = DictationState::default();
        state.init_store_for_tests(Some(path));
        (dir, seed, state)
    }

    fn take_record(text: &str, created_ms: u64) -> crate::dictation::store::TakeRecord {
        crate::dictation::store::TakeRecord {
            text: text.to_owned(),
            created_ms,
            duration_ms: 5_000,
            ..crate::dictation::store::TakeRecord::default()
        }
    }

    #[test]
    fn the_panel_read_lists_every_entry() {
        let (_dir, _seed, state) = panel_state();
        let rows = state.history();
        assert_eq!(rows.len(), 2, "both takes read through the panel surface");
        assert!(rows.iter().any(|e| e.audio.is_some()));
    }

    #[test]
    fn delete_drops_entry_and_audio_through_the_state() {
        let (dir, _seed, state) = panel_state();
        let target_id = state.history()[0].id;
        // remember the audio name before the delete clears it
        let audio_name = state.history()[0].audio.clone().expect("audio ref");
        assert_eq!(state.delete_entry(target_id), (true, 0));
        assert_eq!(
            state.delete_entry(target_id),
            (false, 0),
            "the second delete is a no-op"
        );
        let rows = state.history();
        assert_eq!(rows.len(), 1);
        assert!(
            !dir.path()
                .join("dictations.json.audio")
                .join(&audio_name)
                .exists(),
            "the audio file went with the entry"
        );
        // the tray seam's fact: the head drain shows through has_last
        assert!(state.has_last(), "the remaining take still holds the slot");
        assert_eq!(state.clear_all(), (1, 0));
        assert!(!state.has_last(), "clear-all drains the resend slot");
    }

    #[tokio::test]
    async fn retranscribe_rewords_the_entry_with_the_saved_audio() {
        let (_dir, _seed, state) = panel_state();
        let id = state.history()[0].id;
        let stub = crate::dictation::transport::RecordingStubTransport::ok("polished again");
        let text = state
            .retranscribe(&stub, &None, id)
            .await
            .expect("reworded");
        assert_eq!(text, "polished again");
        let row = state
            .history()
            .into_iter()
            .find(|e| e.id == id)
            .expect("row");
        assert_eq!(row.text, "polished again");
        assert!(row.audio.is_some(), "the audio reference stays");
        // the stub saw the take's actual wav bytes
        assert_eq!(
            stub.log.lock().unwrap().len(),
            1,
            "one upload ran, no retry loop"
        );
    }

    #[tokio::test]
    async fn retranscribe_fails_visibly_when_audio_is_gone() {
        let (dir, _seed, state) = panel_state();
        let row = state.history()[0].clone();
        assert!(row.audio.is_some());
        // the toctou: the file goes between panel render and the click
        let audio_path = dir
            .path()
            .join("dictations.json.audio")
            .join(row.audio.expect("name"));
        std::fs::remove_file(&audio_path).unwrap();
        assert!(
            state
                .retranscribe(
                    &crate::dictation::transport::RecordingStubTransport::ok("x"),
                    &None,
                    row.id
                )
                .await
                .is_err(),
            "the audio-file-gone case is a visible refusal, not a crash"
        );
    }

    #[tokio::test]
    async fn retranscribe_fails_when_the_transport_fails() {
        let (_dir, _seed, state) = panel_state();
        let id = state.history()[0].id;
        let before = state.history()[0].text.clone();
        let failing = crate::dictation::transport::RecordingStubTransport {
            log: std::sync::Mutex::new(Vec::new()),
            result: Err(crate::dictation::transport::TransportError::Http(500)),
        };
        assert!(
            state.retranscribe(&failing, &None, id).await.is_err(),
            "a failing upload is a refusal"
        );
        assert_eq!(
            state
                .history()
                .iter()
                .find(|e| e.id == id)
                .expect("row")
                .text,
            before,
            "the entry rewords only on success"
        );
        // a text-only take refuses before the transport ever sees bytes
        let text_only_id = state.history()[1].id;
        assert!(
            state
                .retranscribe(
                    &crate::dictation::transport::RecordingStubTransport::ok("x"),
                    &None,
                    text_only_id
                )
                .await
                .is_err()
        );
        assert!(
            state
                .history()
                .iter()
                .find(|e| e.id == text_only_id)
                .expect("row")
                .text
                == "text only"
        );
    }

    #[test]
    fn even_sub_second_discards_land_at_the_state_level() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = DictationState::default();
        state.init_store_for_tests(Some(dir.path().join("dictations.json")));
        state.record_discarded(400, &[100], 16_000, "discard".into());
        let entries = DictationStore::for_tests(dir.path().join("dictations.json")).history();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].discarded);
    }

    #[test]
    fn a_superseded_take_is_routed_through_the_discard_leg() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = DictationState::default();
        state.init_store_for_tests(Some(dir.path().join("dictations.json")));
        // the supersede leg (start_take's take of the live recording)
        // lands the old take as a flagged entry with its audio —
        // storage is unconditional, so this needs no toggle
        state.record_superseded(capture::Recording::detached(
            vec![100; 2_000],
            16_000,
            std::time::Duration::from_millis(2_500),
        ));
        let entries = DictationStore::for_tests(dir.path().join("dictations.json")).history();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].discarded);
        assert_eq!(entries[0].note.as_deref(), Some("superseded by a new take"));
        assert!(entries[0].audio.is_some());
        // the second supersede is sub-second: it still stores, as its
        // own entry
        state.record_superseded(capture::Recording::detached(
            vec![100; 20],
            16_000,
            std::time::Duration::from_millis(300),
        ));
        assert_eq!(
            DictationStore::for_tests(dir.path().join("dictations.json"))
                .history()
                .len(),
            2
        );
        // and the same one-path shape holds in a fresh store: another
        // supersede lands its own flagged entry
        let dir2 = tempfile::tempdir().expect("tempdir");
        let fresh = DictationState::default();
        fresh.init_store_for_tests(Some(dir2.path().join("dictations.json")));
        fresh.record_superseded(capture::Recording::detached(
            vec![100; 2_000],
            16_000,
            std::time::Duration::from_millis(2_500),
        ));
        let other = DictationStore::for_tests(dir2.path().join("dictations.json")).history();
        assert_eq!(other.len(), 1);
        assert!(other[0].discarded);
        assert!(other[0].audio.is_some());
    }
}
