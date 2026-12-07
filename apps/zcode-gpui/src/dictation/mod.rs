//! Dictation: speak into the composer through the user's Hex app (spec:
//! DICTATION.md). GPUI records the mic and streams it to Hex's loopback API;
//! live text shows in a strip above the composer and the final text is
//! inserted at the caret.

mod capture;
pub(crate) mod hex_api;
#[cfg(test)]
mod hex_api_tests;
mod mic_mute;
mod resample;
pub(crate) mod transcript;
mod view;
pub(crate) mod worker;
#[cfg(test)]
mod worker_tests;

use std::time::{Duration, Instant};
use worker::Update;

/// How long a "is Hex installed?" answer is reused before the file is checked again.
const PRESENCE_RECHECK: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) enum Phase {
    #[default]
    Idle,
    /// Recording; the transcript so far.
    Listening(String),
    /// Stopped; Hex is finishing. Keeps the last live text on screen.
    Transcribing(String),
}

/// What the view does after a worker update.
#[derive(Debug, PartialEq)]
pub(crate) enum Applied {
    Nothing,
    Insert(String),
    Error(String),
}

/// UI-side dictation state, one per window (`RootView.dictation`).
#[derive(Default)]
pub(crate) struct DictationUi {
    pub(crate) phase: Phase,
    /// Bumped per dictation and on cancel; older workers' updates are dropped.
    generation: u64,
    handle: Option<worker::Handle>,
    presence: Option<(Instant, bool)>,
}

impl DictationUi {
    /// Whether Hex's discovery file exists, rechecked at most every 5 s.
    pub(crate) fn hex_present(&mut self, now: Instant) -> bool {
        match self.presence {
            Some((at, present)) if now.saturating_duration_since(at) < PRESENCE_RECHECK => present,
            _ => {
                let present = hex_api::discovery_file().is_some_and(|path| path.is_file());
                self.presence = Some((now, present));
                present
            }
        }
    }

    /// Starts a dictation and returns its generation (for routing updates).
    pub(crate) fn begin(&mut self, handle: worker::Handle) -> u64 {
        self.generation += 1;
        self.handle = Some(handle);
        self.phase = Phase::Listening(String::new());
        self.generation
    }

    pub(crate) fn stop(&mut self) {
        if let (Phase::Listening(live), Some(handle)) = (&self.phase, &self.handle) {
            handle.stop();
            self.phase = Phase::Transcribing(live.clone());
        }
    }

    /// Drops the worker (which cancels the Hex stream) and ignores its later updates.
    pub(crate) fn cancel(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.cancel();
        }
        self.generation += 1;
        self.phase = Phase::Idle;
    }

    pub(crate) fn apply(&mut self, generation: u64, update: Update) -> Applied {
        if generation != self.generation {
            return Applied::Nothing;
        }
        let end = |this: &mut Self| {
            this.handle = None;
            this.phase = Phase::Idle;
        };
        match update {
            Update::Live(text) => {
                match &mut self.phase {
                    Phase::Listening(live) | Phase::Transcribing(live) => *live = text,
                    Phase::Idle => {}
                }
                Applied::Nothing
            }
            Update::Transcribing => {
                if let Phase::Listening(live) = &self.phase {
                    self.phase = Phase::Transcribing(live.clone());
                }
                Applied::Nothing
            }
            Update::Final(text) => {
                end(self);
                Applied::Insert(text)
            }
            Update::Cancelled => {
                end(self);
                Applied::Nothing
            }
            Update::Failed(message) => {
                end(self);
                Applied::Error(message)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started() -> (DictationUi, u64, std::sync::mpsc::Receiver<worker::Command>) {
        // A handle with no worker behind it: only the UI state is under test.
        let mut ui = DictationUi::default();
        let (handle, probe) = worker::test_handle();
        let generation = ui.begin(handle);
        (ui, generation, probe)
    }

    #[test]
    fn live_text_then_final_inserts_once() {
        let (mut ui, generation, _) = started();
        ui.apply(generation, Update::Live("Hello".into()));
        assert_eq!(ui.phase, Phase::Listening("Hello".into()));
        ui.stop();
        assert_eq!(ui.phase, Phase::Transcribing("Hello".into()));
        ui.apply(generation, Update::Live("Hello world".into()));
        assert_eq!(ui.phase, Phase::Transcribing("Hello world".into()));
        assert_eq!(
            ui.apply(generation, Update::Final("Hello world.".into())),
            Applied::Insert("Hello world.".into())
        );
        assert_eq!(ui.phase, Phase::Idle);
    }

    #[test]
    fn cancel_ignores_the_old_workers_late_updates() {
        let (mut ui, generation, probe) = started();
        ui.cancel();
        assert_eq!(probe.try_recv(), Ok(worker::Command::Cancel));
        assert_eq!(ui.phase, Phase::Idle);
        assert_eq!(
            ui.apply(generation, Update::Final("late".into())),
            Applied::Nothing
        );
    }

    #[test]
    fn failure_returns_to_idle_with_the_message() {
        let (mut ui, generation, _) = started();
        assert_eq!(
            ui.apply(generation, Update::Failed("boom".into())),
            Applied::Error("boom".into())
        );
        assert_eq!(ui.phase, Phase::Idle);
    }
}
