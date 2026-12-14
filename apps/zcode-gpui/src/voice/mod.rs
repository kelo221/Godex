//! Desktop speech. GPUI owns admission and status; the worker owns synthesis and playback.

#[cfg(not(target_os = "android"))]
mod model;
#[cfg(not(target_os = "android"))]
mod process;
mod rpc;
#[cfg(test)]
mod rpc_tests;
pub(crate) mod rules;

use crate::shared::voice_settings::VoiceSettings;
use gpui::App;
#[cfg(not(target_os = "android"))]
use process::{Worker, WorkerEvent};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum VoiceStatus {
    NotStarted,
    Loading,
    Downloading { file: String, percent: u32 },
    Ready,
    Failed { code: String, message: String },
}

pub(crate) struct VoiceService {
    pub(crate) status: VoiceStatus,
    pub(crate) window_active: bool,
    pub(crate) ledger: rules::TurnLedger,
    #[cfg(not(target_os = "android"))]
    worker: Option<Worker>,
    generation: u64,
    next_id: u64,
    pending: HashSet<u64>,
}

impl VoiceService {
    pub(crate) fn new() -> Self {
        Self {
            status: VoiceStatus::NotStarted,
            window_active: true,
            ledger: Default::default(),
            #[cfg(not(target_os = "android"))]
            worker: None,
            generation: 0,
            next_id: 0,
            pending: HashSet::new(),
        }
    }

    #[cfg(all(test, feature = "godex-preview", not(target_os = "android")))]
    pub(crate) fn test_idle(&self) -> bool {
        self.pending.is_empty()
    }

    #[cfg(test)]
    fn running(&self) -> bool {
        #[cfg(not(target_os = "android"))]
        return self.worker.is_some();
        #[cfg(target_os = "android")]
        false
    }

    fn stop(&mut self) {
        // 旧事件可能已排进 GPUI；先切换代次，再通知工作线程，避免误结束同编号的新任务。
        self.generation += 1;
        self.pending.clear();
        #[cfg(not(target_os = "android"))]
        if let Some(worker) = &self.worker {
            worker.stop(self.generation);
        }
        if !matches!(self.status, VoiceStatus::Failed { .. }) {
            self.status = VoiceStatus::NotStarted;
        }
    }

    pub(crate) fn shutdown(&mut self) {
        self.stop();
        #[cfg(not(target_os = "android"))]
        drop(self.worker.take());
    }

    #[cfg(not(target_os = "android"))]
    fn apply_worker_event(&mut self, generation: u64, event: WorkerEvent) -> bool {
        if self.generation != generation {
            return false;
        }
        match event {
            WorkerEvent::Started(id) => return self.pending.contains(&id),
            WorkerEvent::Spoken(id) | WorkerEvent::Dropped(id) => return self.pending.remove(&id),
            WorkerEvent::Loading => self.status = VoiceStatus::Loading,
            WorkerEvent::Downloading(percent) => {
                self.status = VoiceStatus::Downloading {
                    file: "model.q8.gguf".into(),
                    percent: percent.into(),
                };
            }
            WorkerEvent::Ready => self.status = VoiceStatus::Ready,
            WorkerEvent::Unloaded if !self.pending.is_empty() => return false,
            WorkerEvent::Unloaded => self.status = VoiceStatus::NotStarted,
            WorkerEvent::Failed { id, code, message } => {
                if !self.pending.contains(&id) {
                    return false;
                }
                self.status = VoiceStatus::Failed { code, message };
                self.shutdown();
            }
            WorkerEvent::Exited => {
                self.status = VoiceStatus::Failed {
                    code: "worker".into(),
                    message: "Voice worker stopped unexpectedly".into(),
                };
                self.shutdown();
            }
        }
        true
    }
}

/// The committed voice settings (defaults when unset or no owner exists).
pub(crate) fn settings(cx: &App) -> VoiceSettings {
    cx.try_global::<crate::shared::preferences::PreferenceOwner>()
        .and_then(|owner| owner.0.read(cx).snapshot.gpui_voice.clone())
        .unwrap_or_default()
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

    #[test]
    fn stop_invalidates_old_events_even_when_the_next_line_reuses_the_id() {
        use super::process::WorkerEvent;

        let mut service = VoiceService::new();
        let old = service.generation;
        service.pending.insert(7);
        service.stop();
        assert!(service.pending.is_empty());
        let current = service.generation;
        assert_ne!(current, old);
        service.pending.insert(7);
        assert!(service.apply_worker_event(current, WorkerEvent::Loading));
        for event in [
            WorkerEvent::Started(7),
            WorkerEvent::Spoken(7),
            WorkerEvent::Dropped(7),
            WorkerEvent::Downloading(42),
            WorkerEvent::Ready,
            WorkerEvent::Unloaded,
            WorkerEvent::Failed {
                id: 7,
                code: "audio".into(),
                message: "old device error".into(),
            },
        ] {
            assert!(!service.apply_worker_event(old, event));
            assert_eq!(service.status, VoiceStatus::Loading);
            assert!(service.pending.contains(&7));
        }
        assert!(service.apply_worker_event(current, WorkerEvent::Ready));
        assert_eq!(service.status, VoiceStatus::Ready);
        assert!(service.apply_worker_event(current, WorkerEvent::Started(7)));
        assert!(service.apply_worker_event(current, WorkerEvent::Spoken(7)));
        assert!(service.pending.is_empty());
        service.pending.insert(8);
        for late in [
            WorkerEvent::Started(7),
            WorkerEvent::Spoken(7),
            WorkerEvent::Dropped(7),
        ] {
            assert!(!service.apply_worker_event(current, late));
            assert!(service.pending.contains(&8));
        }
        assert!(service.apply_worker_event(current, WorkerEvent::Dropped(8)));
        assert!(service.apply_worker_event(current, WorkerEvent::Unloaded));
        assert_eq!(service.status, VoiceStatus::NotStarted);
    }

    #[test]
    fn shutdown_invalidates_events_before_any_replacement_starts() {
        use super::process::WorkerEvent;

        let mut service = VoiceService::new();
        let prior = service.generation;
        service.pending.insert(1);
        service.shutdown();
        assert_ne!(service.generation, prior);
        assert!(service.pending.is_empty());
        assert!(!service.apply_worker_event(prior, WorkerEvent::Ready));
        assert_eq!(service.status, VoiceStatus::NotStarted);
    }

    #[test]
    fn progress_and_failures_apply_only_to_the_live_worker() {
        use super::process::WorkerEvent;
        let mut service = VoiceService::new();
        service.pending.insert(2);
        assert!(service.apply_worker_event(0, WorkerEvent::Downloading(42)));
        assert!(matches!(
            service.status,
            VoiceStatus::Downloading { percent: 42, .. }
        ));
        let error = |id| WorkerEvent::Failed {
            id,
            code: "audio".into(),
            message: "No output device".into(),
        };
        assert!(!service.apply_worker_event(0, error(1)));
        assert!(service.apply_worker_event(0, error(2)));
        assert!(!service.apply_worker_event(0, WorkerEvent::Ready));
        assert!(matches!(service.status, VoiceStatus::Failed { .. }));
        assert!(service.pending.is_empty());
    }
}
