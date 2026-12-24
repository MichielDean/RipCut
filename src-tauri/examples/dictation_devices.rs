//! `cargo run --example dictation_devices` — list cpal's view of the audio
//! input devices on this machine.
use cpal::traits::{DeviceTrait, HostTrait};

fn main() {
    for host_id in cpal::available_hosts() {
        let Ok(host) = cpal::host_from_id(host_id) else {
            println!("host {host_id:?} unavailable");
            continue;
        };
        let default = host
            .default_input_device()
            .map(|d| d.to_string())
            .unwrap_or_else(|| "none".to_string());
        println!("host {host_id:?} default_input: {default}");
        for device in host.devices().into_iter().flatten() {
            let name = device.to_string();
            let supported = device
                .supported_input_configs()
                .map(|c| c.count())
                .unwrap_or(0);
            let default_cfg = device
                .default_input_config()
                .map(|c| {
                    format!(
                        "{} Hz {} ch {:?}",
                        c.sample_rate(),
                        c.channels(),
                        c.sample_format()
                    )
                })
                .unwrap_or_else(|e| format!("no default config: {e}"));
            println!("  device: {name} [{supported} input configs] {default_cfg}");
        }
    }
}
