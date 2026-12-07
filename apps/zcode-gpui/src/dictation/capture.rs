//! Default-microphone capture (DICTATION.md). The cpal stream isn't `Send`, so
//! it lives on its own thread; dropping [`Capture`] stops it and releases the mic.

use std::sync::mpsc::{Receiver, Sender, SyncSender};

pub(crate) struct Capture {
    /// The input device's name, for error messages.
    pub(crate) device: String,
    stop: Option<Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Opens the default input device and sends 16 kHz mono chunks to `audio`.
/// Returns once the stream is playing, or with the reason it couldn't start.
pub(crate) fn start(audio: Sender<Vec<f32>>) -> Result<Capture, String> {
    let (stop_tx, stop_rx) = std::sync::mpsc::channel();
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    let thread = std::thread::Builder::new()
        .name("gcode-dictation-mic".into())
        .spawn(move || run(audio, stop_rx, ready_tx))
        .map_err(|e| e.to_string())?;
    let mut capture = Capture {
        device: String::new(),
        stop: Some(stop_tx),
        thread: Some(thread),
    };
    match ready_rx.recv() {
        Ok(Ok(device)) => {
            capture.device = device;
            Ok(capture)
        }
        Ok(Err(reason)) => Err(reason),
        Err(_) => Err("microphone thread ended".into()),
    }
}

type Ready = SyncSender<Result<String, String>>;

#[cfg(not(target_os = "android"))]
fn run(audio: Sender<Vec<f32>>, stop: Receiver<()>, ready: Ready) {
    // Unmute first so the first chunk isn't silence; the guard outlives the
    // stream and mutes the mic again only if it was muted before.
    let mute = super::mic_mute::MuteGuard::unmute_default();
    match open(audio) {
        Ok((stream, device)) => {
            let _ = ready.send(Ok(device));
            // Blocks until `Capture` drops its sender; the stream drops after.
            let _ = stop.recv();
            drop(stream);
            drop(mute);
        }
        Err(reason) => {
            let _ = ready.send(Err(reason));
        }
    }
}

#[cfg(target_os = "android")]
fn run(_: Sender<Vec<f32>>, _: Receiver<()>, ready: Ready) {
    let _ = ready.send(Err("not supported on this device".into()));
}

#[cfg(not(target_os = "android"))]
fn open(audio: Sender<Vec<f32>>) -> Result<(cpal::Stream, String), String> {
    use cpal::SampleFormat as F;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    let device = cpal::default_host()
        .default_input_device()
        .ok_or_else(|| "no input device".to_string())?;
    let name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "default input".into());
    let supported = device.default_input_config().map_err(|e| e.to_string())?;
    let config = supported.config();
    let stream = match supported.sample_format() {
        F::F32 => build::<f32>(&device, config, audio),
        F::I16 => build::<i16>(&device, config, audio),
        F::U16 => build::<u16>(&device, config, audio),
        F::I32 => build::<i32>(&device, config, audio),
        F::U8 => build::<u8>(&device, config, audio),
        F::F64 => build::<f64>(&device, config, audio),
        other => return Err(format!("unsupported sample format {other:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, name))
}

#[cfg(not(target_os = "android"))]
fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    audio: Sender<Vec<f32>>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    use super::resample::Resampler;
    use cpal::traits::DeviceTrait;

    let mut resampler = Resampler::new(config.sample_rate, config.channels);
    let mut floats = Vec::new();
    device
        .build_input_stream::<T, _, _>(
            config,
            move |data: &[T], _| {
                floats.clear();
                floats.extend(data.iter().map(|s| s.to_sample::<f32>()));
                let mut out = Vec::with_capacity(floats.len() / 2);
                resampler.push(&floats, &mut out);
                if !out.is_empty() {
                    let _ = audio.send(out);
                }
            },
            |error| eprintln!("[zcode-gpui] dictation: microphone stream error: {error}"),
            None,
        )
        .map_err(|e| e.to_string())
}
