use super::worker::{Update, live_session_round_trip};

/// Live check against a running Hex: `HEX_PROBE_WAV=<16 kHz mono s16 wav>
/// cargo test --lib live_hex -- --ignored --nocapture`.
#[test]
#[ignore = "needs a running Hex and HEX_PROBE_WAV"]
fn live_hex_streams_a_wav_file() {
    let path = std::env::var("HEX_PROBE_WAV").expect("HEX_PROBE_WAV");
    let bytes = std::fs::read(path).unwrap();
    // Skip the 44-byte canonical WAV header; s16le -> f32.
    let samples: Vec<f32> = bytes[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
        .collect();
    let (updates, mut inbox) = futures::channel::mpsc::unbounded();
    let text = live_session_round_trip(&samples, updates).unwrap();
    let mut live = 0;
    while let Ok(update) = inbox.try_recv() {
        if let Update::Live(text) = update {
            println!("live: {text}");
            live += 1;
        }
    }
    println!("final: {text}");
    assert!(!text.trim().is_empty());
    assert!(live > 0, "no live updates arrived");
}

/// Live check of the default microphone: `cargo test --lib live_mic -- --ignored --nocapture`.
#[test]
#[ignore = "needs a microphone"]
fn live_mic_delivers_sixteen_khz() {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    if let Some(device) = host.default_input_device() {
        println!("default input: {:?}", device.description());
    }
    for device in host.input_devices().into_iter().flatten() {
        println!("input: {:?}", device.description().map(|d| d.to_string()));
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let capture = super::capture::start(tx).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(2));
    drop(capture);
    let samples: Vec<f32> = rx.try_iter().flatten().collect();
    let peak = samples.iter().fold(0f32, |m, s| m.max(s.abs()));
    println!("{} samples in 2 s, peak {peak:.4}", samples.len());
    assert!((28_000..=36_000).contains(&samples.len()));
}

/// Live check of the mute guard: reports whether the default mic was muted
/// and restores it. `cargo test --lib live_mute -- --ignored --nocapture`.
#[test]
#[ignore = "touches the real default microphone"]
fn live_mute_guard_restores_the_mic() {
    let guard = super::mic_mute::MuteGuard::unmute_default();
    println!("default mic was muted: {}", guard.changed());
    let (tx, rx) = std::sync::mpsc::channel();
    let capture = super::capture::start(tx).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1));
    drop(capture);
    let peak = rx.try_iter().flatten().fold(0f32, |m, s| m.max(s.abs()));
    println!("peak while unmuted: {peak:.4}");
    drop(guard);
}
