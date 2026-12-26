//! `cargo run --release --example dictation_probe` — live measurements for
//! ticket #194 against the real deployed dictation server:
//!   1. multipart upload latency for a ~320 KB clip (10 s @ 16 kHz mono)
//!   2. 48 kHz → 16 kHz resample cost for a 10 s clip
//!   3. cpal first-buffer latency, when an input device exists
//!   4. end-to-end spoken take: TTS-synthesized wav → normalize → server
//!      transcript, proving the polished-text contract
use std::time::{Duration, Instant};

use ripcut_lib::dictation::resample::resample_to_16k;
use ripcut_lib::dictation::transport::{DictationTransport, HttpTransport};
use ripcut_lib::dictation::wav::{PCM16_SAMPLE_RATE, encode_wav_pcm16};

fn main() {
    let endpoint = std::env::var("RIPCUT_DICTATION_ENDPOINT")
        .unwrap_or_else(|_| "http://127.0.0.1:11435".into());
    println!("server: {endpoint}");

    // 1. resample cost: 10 s of 48 kHz in
    let source: Vec<i16> = (0..48_000 * 10)
        .map(|i| ((i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 12000.0) as i16)
        .collect();
    let start = Instant::now();
    let downsampled = resample_to_16k(&source, 48_000);
    println!(
        "resample 48k→16k, 10 s clip: {:?} ({} → {} samples)",
        start.elapsed(),
        source.len(),
        downsampled.len()
    );

    // 2. multipart upload latency, ~320 KB: cold first request then warm
    let wav = encode_wav_pcm16(&downsampled, PCM16_SAMPLE_RATE);
    println!("clip size: {} bytes", wav.len());
    let transport = HttpTransport::new(&endpoint).expect("transport");
    match transport
        .transcribe(wav.clone(), None)
        .await_block(&blocking_runtime())
    {
        Ok(text) => println!("upload (cold, ~320 KB): first request returned transcript: {text:?}"),
        Err(e) => println!("upload failed: {e}"),
    }
    for i in 1..=2 {
        let start = Instant::now();
        match transport
            .transcribe(wav.clone(), None)
            .await_block(&blocking_runtime())
        {
            Ok(_) => println!("upload warm #{i}: {:?}", start.elapsed()),
            Err(e) => println!("upload warm #{i} failed: {e}"),
        }
    }

    // 3. cpal first-buffer latency, default input device
    probe_first_buffer();

    // 4. full spoken take through the same normalize+upload path
    spoken_take(&endpoint);
}

fn blocking_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

trait AwaitBlocking {
    fn await_block(self, rt: &tokio::runtime::Runtime) -> Result<String, String>;
}

impl AwaitBlocking for ripcut_lib::dictation::transport::TranscribeFut<'_> {
    fn await_block(self, rt: &tokio::runtime::Runtime) -> Result<String, String> {
        rt.block_on(async move {
            tokio::time::timeout(Duration::from_secs(120), self)
                .await
                .map_err(|_| "timed out".to_string())?
                .map_err(|e| e.to_string())
        })
    }
}

fn probe_first_buffer() {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .filter(|d| d.default_input_config().is_ok())
        .or_else(|| {
            host.devices()
                .ok()?
                .find(|d| d.default_input_config().is_ok())
        });
    let Some(device) = device else {
        println!("cpal first-buffer: no input device on this machine");
        return;
    };
    let device_name = device.to_string();
    let Ok(config) = device.default_input_config() else {
        println!("cpal first-buffer: no default input config on {device_name}");
        return;
    };
    let stream_config = config.config();
    let started = Instant::now();
    let first = std::sync::Arc::new(std::sync::Mutex::new(None::<Duration>));
    let stream = match config.sample_format() {
        cpal::SampleFormat::I16 => mk_stream::<i16>(&device, stream_config, first.clone(), started),
        cpal::SampleFormat::F32 => mk_stream::<f32>(&device, stream_config, first.clone(), started),
        cpal::SampleFormat::U16 => mk_stream::<u16>(&device, stream_config, first.clone(), started),
        other => {
            println!("cpal first-buffer: unsupported format {other:?}");
            return;
        }
    };
    let Some(stream) = stream else {
        println!("cpal first-buffer: could not open input stream");
        return;
    };
    stream.play().expect("play");
    std::thread::sleep(Duration::from_millis(300));
    println!(
        "cpal first-buffer ({} Hz, {} ch): {:?}",
        config.sample_rate(),
        config.channels(),
        first.lock().unwrap().unwrap_or_default()
    );
}

fn mk_stream<T: cpal::SizedSample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    first: std::sync::Arc<std::sync::Mutex<Option<Duration>>>,
    started: Instant,
) -> Option<cpal::Stream> {
    use cpal::traits::DeviceTrait;
    device
        .build_input_stream(
            config,
            move |_: &[T], _| {
                let mut slot = first.lock().unwrap();
                if slot.is_none() {
                    *slot = Some(started.elapsed());
                }
            },
            |_: cpal::Error| {},
            None,
        )
        .ok()
}

/// TTS a spoken sentence, run it through the same normalize + upload path,
/// and print the server's polished transcript. espeak-ng on Linux, `say`
/// on macOS — both write a plain PCM16 wav the reader handles.
fn tts_command(wav: &str, text: &str) -> std::process::Command {
    #[cfg(target_os = "macos")]
    {
        let mut say = std::process::Command::new("say");
        say.args([
            "-v",
            "Samantha",
            "--data-format=LEI16@22050",
            "-o",
            wav,
            text,
        ]);
        say
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut espeak = std::process::Command::new("espeak-ng");
        espeak.args(["-v", "en-us", "-s", "160", "-w", wav, text]);
        espeak
    }
}

fn spoken_take(endpoint: &str) {
    let wav_path = std::env::temp_dir().join("ripcut-probe-spoken.wav");
    let text = "Hello from ripcut dictation, this is a live take through the deployed server.";
    let wav_str = wav_path.to_string_lossy().to_string();
    let mut invocation = tts_command(&wav_str, text);
    let Ok(status) = invocation.status() else {
        println!("spoken take: tts unavailable");
        return;
    };
    if !status.success() {
        println!("spoken take: tts failed");
        return;
    }
    let Ok(reader) = hound::WavReader::open(&wav_path) else {
        println!("spoken take: could not read TTS wav");
        return;
    };
    let spec = reader.spec();
    let samples: Vec<i16> = reader.into_samples::<i16>().map_while(Result::ok).collect();
    let normalized = if spec.sample_rate == PCM16_SAMPLE_RATE {
        samples.clone()
    } else {
        resample_to_16k(&samples, spec.sample_rate)
    };
    let wav = encode_wav_pcm16(&normalized, PCM16_SAMPLE_RATE);
    println!(
        "spoken take: {} bytes ({} frames @ {} Hz source)",
        wav.len(),
        samples.len(),
        spec.sample_rate
    );
    let transport = HttpTransport::new(endpoint).expect("transport");
    let start = Instant::now();
    match transport
        .transcribe(wav, None)
        .await_block(&blocking_runtime())
    {
        Ok(text) => println!(
            "spoken take full loop: {:?} → transcript: {text:?}",
            start.elapsed()
        ),
        Err(e) => println!("spoken take failed: {e}"),
    }
}
