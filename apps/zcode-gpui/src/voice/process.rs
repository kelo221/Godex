//! In-process voice worker. One mutex serializes queue admission, cancellation
//! and handing a buffer to Rodio. No model, device or thread waits under it.

use super::model;
use crate::shared::voice_settings::VoiceSettings;
use futures::channel::mpsc::UnboundedSender;
use std::collections::VecDeque;
use std::num::{NonZeroU16, NonZeroU32};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const MAX_WAITING: usize = 3;
const IDLE_UNLOAD: Duration = Duration::from_secs(30);

type Notice = (u64, WorkerEvent);

#[derive(Debug, PartialEq)]
pub(super) enum WorkerEvent {
    Loading,
    Downloading(u8),
    Ready,
    Started(u64),
    Spoken(u64),
    Dropped(u64),
    Failed {
        id: u64,
        code: String,
        message: String,
    },
    Unloaded,
    Exited,
}

pub(super) struct SpeechLine {
    generation: u64,
    id: u64,
    text: String,
    speed: f32,
    volume: f32,
}

impl SpeechLine {
    pub(super) fn new(generation: u64, id: u64, text: &str, settings: &VoiceSettings) -> Self {
        Self {
            generation,
            id,
            text: text.into(),
            speed: settings.speed,
            volume: settings.volume,
        }
    }
}

#[derive(Default)]
struct WorkerState {
    generation: u64,
    closed: bool,
    active: Option<(u64, u64)>,
    interrupt: Option<Box<dyn FnOnce() + Send>>,
    waiting: VecDeque<SpeechLine>,
    idle_since: Option<Instant>,
}

impl WorkerState {
    fn enqueue(&mut self, line: SpeechLine) -> Option<Notice> {
        self.idle_since = None;
        self.waiting.push_back(line);
        if self.waiting.len() > MAX_WAITING {
            return self
                .waiting
                .pop_front()
                .map(|old| (old.generation, WorkerEvent::Dropped(old.id)));
        }
        None
    }

    fn take_next(&mut self) -> Option<SpeechLine> {
        if self.active.is_some() {
            return None;
        }
        let line = self.waiting.pop_front()?;
        self.active = Some((line.generation, line.id));
        Some(line)
    }

    fn start_playback(
        &mut self,
        generation: u64,
        id: u64,
        interrupt: impl FnOnce() + Send + 'static,
    ) -> bool {
        if self.active != Some((generation, id)) {
            return false;
        }
        self.interrupt = Some(Box::new(interrupt));
        true
    }

    fn finish(&mut self, generation: u64, id: u64, now: Instant) -> Option<Notice> {
        if self.active != Some((generation, id)) {
            return None;
        }
        self.active = None;
        self.interrupt = None;
        if self.waiting.is_empty() {
            self.idle_since = Some(now);
        }
        Some((generation, WorkerEvent::Spoken(id)))
    }

    fn stop(&mut self, now: Instant) -> Vec<Notice> {
        if let Some(interrupt) = self.interrupt.take() {
            interrupt();
        }
        let mut dropped = Vec::new();
        if let Some((generation, id)) = self.active.take() {
            dropped.push((generation, WorkerEvent::Dropped(id)));
        }
        dropped.extend(
            self.waiting
                .drain(..)
                .map(|line| (line.generation, WorkerEvent::Dropped(line.id))),
        );
        if !dropped.is_empty() {
            self.idle_since = Some(now);
        }
        dropped
    }

    fn take_idle_unload(&mut self, now: Instant) -> bool {
        self.idle_since
            .take_if(|last| now.saturating_duration_since(*last) >= IDLE_UNLOAD)
            .is_some()
    }
}

struct Shared {
    state: Mutex<WorkerState>,
    wake: Condvar,
    events: UnboundedSender<Notice>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, WorkerState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn emit(&self, notice: Notice) {
        let _ = self.events.unbounded_send(notice);
    }

    fn cancel(&self, generation: Option<u64>) {
        let mut state = self.lock();
        if let Some(generation) = generation {
            state.generation = generation;
        } else {
            state.closed = true;
        }
        for dropped in state.stop(Instant::now()) {
            self.emit(dropped);
        }
        self.wake.notify_one();
    }

    fn next(&self) -> Work {
        let mut state = self.lock();
        loop {
            if state.closed {
                return Work::Exit;
            }
            if let Some(line) = state.take_next() {
                return Work::Speak(line);
            }
            let now = Instant::now();
            if state.take_idle_unload(now) {
                return Work::Unload(state.generation);
            }
            state = match state.idle_since {
                Some(last) => {
                    self.wake
                        .wait_timeout(state, (last + IDLE_UNLOAD).saturating_duration_since(now))
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
                None => self.wake.wait(state).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }
}

enum Work {
    Speak(SpeechLine),
    Unload(u64),
    Exit,
}

pub(super) struct Worker(Arc<Shared>);

impl Worker {
    pub(super) fn spawn(generation: u64, events: UnboundedSender<Notice>) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(WorkerState {
                generation,
                ..Default::default()
            }),
            wake: Condvar::new(),
            events,
        });
        let thread = shared.clone();
        std::thread::Builder::new()
            .name("voice-worker".into())
            .spawn(move || {
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&thread))).is_err()
                {
                    let mut state = thread.lock();
                    state.closed = true;
                    thread.emit((state.generation, WorkerEvent::Exited));
                }
            })?;
        Ok(Self(shared))
    }

    pub(super) fn enqueue(&self, line: SpeechLine) -> bool {
        let mut state = self.0.lock();
        if state.closed || state.generation != line.generation {
            return false;
        }
        if let Some(dropped) = state.enqueue(line) {
            self.0.emit(dropped);
        }
        self.0.wake.notify_one();
        true
    }

    pub(super) fn stop(&self, generation: u64) {
        self.0.cancel(Some(generation));
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Never join on GPUI: a cancelled model load may still be unwinding.
        self.0.cancel(None);
    }
}

fn run(shared: &Shared) {
    let mut synth = None;
    loop {
        let line = match shared.next() {
            Work::Exit => return,
            Work::Unload(generation) => {
                synth = None;
                shared.emit((generation, WorkerEvent::Unloaded));
                continue;
            }
            Work::Speak(line) => line,
        };
        let result = speak(shared, &line, &mut synth);
        let mut state = shared.lock();
        if state.active != Some((line.generation, line.id)) {
            continue;
        }
        match result {
            Ok(()) => {
                if let Some(spoken) = state.finish(line.generation, line.id, Instant::now()) {
                    shared.emit(spoken);
                }
            }
            Err((code, message)) => {
                shared.emit((
                    line.generation,
                    WorkerEvent::Failed {
                        id: line.id,
                        code: code.into(),
                        message,
                    },
                ));
                // Failure is terminal for this line. Others never began playback.
                state.active = None;
                for dropped in state.stop(Instant::now()) {
                    shared.emit(dropped);
                }
                drop(state);
                synth = None;
            }
        }
    }
}

type SpeechError = (&'static str, String);

fn speak(
    shared: &Shared,
    line: &SpeechLine,
    synth: &mut Option<ptts::synth::Synth>,
) -> Result<(), SpeechError> {
    let generation = line.generation;
    let id = line.id;
    let cancelled = || shared.lock().active != Some((generation, id));
    let synth = match synth {
        Some(synth) => synth,
        None => {
            shared.emit((generation, WorkerEvent::Loading));
            let loaded = model::load(
                |percent| shared.emit((generation, WorkerEvent::Downloading(percent))),
                cancelled,
            )
            .map_err(|message| ("model", message))?;
            synth.insert(loaded)
        }
    };
    if cancelled() {
        return Ok(());
    }
    shared.emit((generation, WorkerEvent::Ready));
    let rate = NonZeroU32::new(synth.sample_rate())
        .ok_or_else(|| ("model", "Invalid voice sample rate".into()))?;
    let (errors, rx) = std::sync::mpsc::sync_channel(1);
    let mut device = rodio::DeviceSinkBuilder::from_default_device()
        .and_then(|builder| {
            builder
                .with_error_callback(move |error| {
                    let _ = errors.try_send(error);
                })
                .open_sink_or_fallback()
        })
        .map_err(|error| ("audio", format!("Audio output failed: {error}")))?;
    device.log_on_drop(false);
    let player = Arc::new(rodio::Player::connect_new(device.mixer()));
    player.set_speed(line.speed);
    player.set_volume(line.volume);
    let check_audio = || match rx.try_recv() {
        Ok(error) => Err(("audio", format!("Audio output failed: {error}"))),
        Err(_) => Ok(()),
    };
    let synth_error = |error| ("synthesis", format!("Speech synthesis failed: {error}"));
    let mut started = false;
    for chunk in synth.stream(&line.text).map_err(synth_error)? {
        if cancelled() {
            return Ok(());
        }
        let pcm = chunk.map_err(synth_error)?;
        if pcm.is_empty() {
            continue;
        }
        // Bound synthesized audio ahead of playback; never wait for the whole line.
        while player.len() >= 3 {
            if cancelled() {
                return Ok(());
            }
            check_audio()?;
            std::thread::sleep(Duration::from_millis(5));
        }
        check_audio()?;
        let buffer = rodio::buffer::SamplesBuffer::new(NonZeroU16::MIN, rate, pcm);
        // Rodio 在 stop 后 append 会恢复播放；检查代次与入队必须和 stop 互斥。
        let mut state = shared.lock();
        if state.active != Some((generation, id)) {
            return Ok(());
        }
        if !started {
            let playback = player.clone();
            if !state.start_playback(generation, id, move || playback.stop()) {
                return Ok(());
            }
            shared.emit((generation, WorkerEvent::Started(id)));
            started = true;
        }
        player.append(buffer);
    }
    if !started {
        return Err(("synthesis", "Speech synthesis produced no audio".into()));
    }
    while !player.empty() && !cancelled() {
        check_audio()?;
        std::thread::sleep(Duration::from_millis(5));
    }
    check_audio()
}

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
