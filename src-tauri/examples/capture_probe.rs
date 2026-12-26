//! Windows/WASAPI capture verification probe (Mokey-local): opens the
//! default input device with cpal 0.18 exactly like dictation capture does
//! (device format → mono i16 downmix via the real downmix function) and
//! reports first-buffer latency and whether non-silent audio arrives. No
//! reqwest: isolates the platform capture path from the TLS build chain.
use ripcut_lib::dictation::capture::{Generation, Recording};

fn main() {
    let gens = Generation::default();
    let start = std::time::Instant::now();
    let recording = match Recording::start(&gens, None, None) {
        Ok(r) => r,
        Err(e) => {
            println!("capture failed to start: {e}");
            return;
        }
    };
    println!(
        "stream opened in {:?}: {} Hz, {} ch, token={}",
        start.elapsed(),
        recording.device_sample_rate,
        recording.device_channels,
        recording.generation_token
    );
    std::thread::sleep(std::time::Duration::from_millis(800));
    let first = recording.first_buffer_latency();
    println!("first-buffer: {:?}", first.unwrap_or_default());
    // finalize: on a quiet machine the silence gate will reject the take —
    // that is the correct behavior and we print it as such
    match recording.finalize() {
        Ok(take) => {
            let peak = take.samples.iter().map(|s| s.abs()).max().unwrap_or(0);
            println!(
                "take captured: {} mono frames @ {} Hz (raw device rate), peak amplitude {peak}",
                take.samples.len(),
                take.device_sample_rate
            );
        }
        Err(discard) => println!("take discarded (expected on silence): {}", discard.reason),
    }
}
