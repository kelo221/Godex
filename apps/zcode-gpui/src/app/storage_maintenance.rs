//! Storage cleanup and database compaction (docs/superpowers/specs/
//! 2026-12-07-storage-retention-and-compaction.md §3): `AppState.storage` decides when the
//! one-shot `storage-maintenance` CLI runs; the CLI decides what is deleted. GPUI is
//! single-instance, so one owner here means one run per app start.
//!
//! Event order:
//! - retention: +90 s after start (or "Clean up now") → spawn `retention` → progress lines
//!   → report → remove purged tasks from lists, conversations, drafts and the sidebar cache →
//!   `v4/storage/sessionData/forget` to every started backend, queued for starting ones
//!   (`storage_forget.rs`) → refresh stats.
//! - compaction (`storage_compaction.rs`): refuse while anything is in flight → unload every
//!   local backend and defer new spawns → wait for their processes to exit → spawn `compact`
//!   (pid recorded in the marker) → respawn the unloaded and deferred workspaces → refresh
//!   stats.

use crate::app::storage_maintenance_process::{self as process, JobEvent};
pub(crate) use crate::app::storage_maintenance_process::{
    CompactionReport, RetentionReport, StorageStats,
};
use crate::app::store::AppState;
use futures::StreamExt;
use gpui::Context;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

/// The auto run waits for startup to settle (spec §4).
const AUTO_RETENTION_DELAY: Duration = Duration::from_secs(90);
/// While another maintenance job runs, the auto run retries this often.
const AUTO_RETENTION_RETRY: Duration = Duration::from_secs(30);
/// Auto runs skip when the last successful run is younger than this (CLI lease row).
const AUTO_MIN_INTERVAL_HOURS: &str = "20";
pub(crate) const PAUSED_STATUS: &str = "idle — paused for database compaction";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StorageJobKind {
    Stats,
    Retention,
    Compaction,
}

pub(crate) struct StorageJob {
    pub(crate) id: u64,
    pub(crate) kind: StorageJobKind,
    /// Retention `(done, total)` trees.
    pub(crate) progress: Option<(u64, u64)>,
}

/// `AppState.storage`: at most one maintenance process at a time.
#[derive(Default)]
pub(crate) struct StorageMaintenance {
    pub(crate) job: Option<StorageJob>,
    next_id: u64,
    auto_scheduled: bool,
    pub(crate) stats: Option<StorageStats>,
    pub(crate) last_retention: Option<RetentionReport>,
    pub(crate) last_compaction: Option<CompactionReport>,
    pub(crate) error: Option<String>,
    /// Arguments of the last job started (diagnostics and tests).
    pub(crate) last_args: Vec<String>,
    /// Workspaces unloaded for compaction plus spawns asked for meanwhile.
    pub(crate) paused: Vec<String>,
    /// A compaction process left running by an earlier GPUI (the marker): no backend may
    /// start until it exits (spec §3 "Detached compaction").
    pub(crate) external: Option<crate::app::storage_compaction::ExternalCompaction>,
    /// Where the compaction child's pid is recorded; `None` in tests and phone mode.
    pub(crate) marker: Option<PathBuf>,
    /// Forget ids for workspaces whose backend was still starting (`storage_forget.rs`).
    pub(crate) pending_forget: HashMap<String, Vec<String>>,
}

impl StorageMaintenance {
    /// The app's owner: desktop builds record and honour the compaction marker.
    pub(crate) fn for_app(remote: bool) -> Self {
        if remote {
            return Self::default();
        }
        let marker = crate::app::storage_compaction::marker_path();
        Self {
            external: crate::app::storage_compaction::live_marker(&marker),
            marker: Some(marker),
            ..Self::default()
        }
    }

    pub(crate) fn compacting(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| job.kind == StorageJobKind::Compaction)
    }

    /// `spawn_workspace` guard: a backend started during `VACUUM` would hit a locked DB,
    /// so the spawn is remembered and replayed when compaction ends.
    pub(crate) fn defer_spawn(&mut self, key: &str) -> bool {
        if !self.compacting() && self.external.is_none() {
            return false;
        }
        if !self.paused.iter().any(|k| k == key) {
            self.paused.push(key.to_owned());
        }
        true
    }

    fn begin(&mut self, kind: StorageJobKind) -> u64 {
        self.next_id += 1;
        // The stats refresh that follows every retention/compaction must not wipe that
        // run's error before the user has seen it.
        if kind != StorageJobKind::Stats {
            self.error = None;
        }
        self.job = Some(StorageJob {
            id: self.next_id,
            kind,
            progress: None,
        });
        self.next_id
    }

    fn owns(&self, id: u64) -> bool {
        self.job.as_ref().is_some_and(|job| job.id == id)
    }
}

impl AppState {
    fn retention_policy(
        cx: &Context<Self>,
    ) -> crate::shared::storage_retention_setting::RetentionPolicy {
        cx.try_global::<crate::shared::preferences::PreferenceOwner>()
            .map(|owner| owner.0.read(cx).snapshot.storage_retention())
            .unwrap_or_default()
    }

    /// Once per app start, after startup settles (desktop builds with local backends only;
    /// isolated Settings mode works on disposable data and never cleans automatically).
    pub(crate) fn schedule_auto_retention(&mut self, cx: &mut Context<Self>) {
        if self.storage.auto_scheduled
            || self.launch_candidates.is_empty()
            || crate::shared::isolation::active().is_some()
        {
            return;
        }
        self.storage.auto_scheduled = true;
        cx.spawn(async move |this, cx| {
            let mut wait = AUTO_RETENTION_DELAY;
            loop {
                cx.background_executor().timer(wait).await;
                let started = this.update(cx, |state, cx| {
                    if state.storage.job.is_some() || state.storage.external.is_some() {
                        return false;
                    }
                    state.start_retention(false, cx);
                    true
                });
                if started.unwrap_or(true) {
                    break;
                }
                wait = AUTO_RETENTION_RETRY;
            }
        })
        .detach();
    }

    /// `forced` is "Clean up now": it ignores the 20 h interval.
    ///
    /// Both rules Off still launches the automatic run (`--subagent-days off --task-days off`):
    /// the CLI then only finishes retention trees a crashed run left in `deleting`, which are
    /// hidden and write-locked until then, and answers skipped/disabled when there are none
    /// (review 2 P1-2; spec §2.3). The settings button stays disabled while Off.
    pub(crate) fn start_retention(&mut self, forced: bool, cx: &mut Context<Self>) {
        let policy = Self::retention_policy(cx);
        if self.storage.job.is_some() || self.storage.external.is_some() {
            return;
        }
        let mut args = vec!["retention".to_owned()];
        args.extend(policy.cli_args());
        if forced {
            args.push("--force".into());
        } else {
            args.extend([
                "--min-interval-hours".into(),
                AUTO_MIN_INTERVAL_HOURS.into(),
            ]);
        }
        self.start_storage_job(StorageJobKind::Retention, args, Vec::new(), cx);
    }

    pub(crate) fn refresh_storage_stats(&mut self, cx: &mut Context<Self>) {
        if self.storage.job.is_none() && self.storage.external.is_none() {
            self.start_storage_job(StorageJobKind::Stats, vec!["stats".into()], Vec::new(), cx);
        }
    }

    /// Starts the one-shot CLI once every pid in `wait_for` has exited (compaction waits for
    /// the backends it unloaded; spec §3).
    pub(crate) fn start_storage_job(
        &mut self,
        kind: StorageJobKind,
        args: Vec<String>,
        wait_for: Vec<u32>,
        cx: &mut Context<Self>,
    ) {
        let Some(launch) = process::first_launch(&self.launch_candidates, &args) else {
            if kind != StorageJobKind::Stats || self.storage.error.is_none() {
                self.storage.error =
                    Some("No backend is available to run storage maintenance.".into());
            }
            self.resume_paused_workspaces(cx);
            cx.notify();
            return;
        };
        let id = self.storage.begin(kind);
        self.push_log(format!("storage maintenance: {}", args.join(" ")));
        self.storage.last_args = args;
        let (tx, rx) = futures::channel::mpsc::unbounded::<JobEvent>();
        // Only compaction owns the DB, so only its child is recorded in the marker.
        let marker = (kind == StorageJobKind::Compaction)
            .then(|| self.storage.marker.clone())
            .flatten();
        cx.spawn(async move |this, cx| {
            crate::app::storage_compaction::wait_for_exit(&wait_for, cx).await;
            std::thread::spawn(move || {
                process::run(&launch, marker.as_deref(), |event| {
                    let _ = tx.unbounded_send(event);
                })
            });
            pump_job(this, cx, id, rx).await;
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn handle_storage_event(
        &mut self,
        id: u64,
        event: JobEvent,
        cx: &mut Context<Self>,
    ) {
        // A report for a job this state no longer owns is stale; ignore it.
        if !self.storage.owns(id) {
            return;
        }
        match event {
            // The spawning thread already wrote the compaction marker (`process::run`).
            JobEvent::Spawned(pid) => self.push_log(format!("storage maintenance pid {pid}")),
            JobEvent::Line(line) => self.handle_storage_line(line, cx),
            JobEvent::Finished(result) => {
                let kind = self.storage.job.take().map(|job| job.kind);
                if let Err(message) = result {
                    self.push_log(format!("storage maintenance failed: {message}"));
                    self.storage.error = Some(message);
                }
                if kind == Some(StorageJobKind::Compaction) {
                    crate::app::storage_compaction::remove_marker(self.storage.marker.as_deref());
                    self.resume_paused_workspaces(cx);
                }
                // Retention and compaction change the sizes the pane shows.
                if matches!(
                    kind,
                    Some(StorageJobKind::Retention | StorageJobKind::Compaction)
                ) {
                    self.refresh_storage_stats(cx);
                }
            }
        }
    }

    pub(crate) fn handle_storage_line(&mut self, line: Value, cx: &mut Context<Self>) {
        let kind = line.get("kind").and_then(Value::as_str).unwrap_or_default();
        match kind {
            "progress" => {
                let field = |name: &str| line.get(name).and_then(Value::as_u64).unwrap_or(0);
                if let Some(job) = self.storage.job.as_mut() {
                    job.progress = Some((field("done"), field("total")));
                }
            }
            "stats" => self.storage.stats = serde_json::from_value(line).ok(),
            "retention" => {
                let Ok(report) = serde_json::from_value::<RetentionReport>(line) else {
                    return;
                };
                self.push_log(format!(
                    "storage retention {}: {} task(s), {} subagent(s), {} session(s), {} file bytes",
                    report.status,
                    report.deleted_tasks,
                    report.deleted_subagents,
                    report.deleted_sessions,
                    report.file_bytes
                ));
                self.apply_retention_report(&report.deleted_task_ids, cx);
                self.storage.last_retention = Some(report);
            }
            "compaction" => {
                let Ok(report) = serde_json::from_value::<CompactionReport>(line) else {
                    return;
                };
                self.push_log(format!(
                    "database compaction {}: {} -> {} bytes",
                    report.status, report.before_bytes, report.after_bytes
                ));
                self.storage.last_compaction = Some(report);
            }
            _ => {}
        }
    }

    pub(crate) fn resume_paused_workspaces(&mut self, cx: &mut Context<Self>) {
        for key in std::mem::take(&mut self.storage.paused) {
            if let Some(ws) = self.ws_mut(&key)
                && (ws.status == PAUSED_STATUS
                    || ws.status == crate::app::storage_compaction::EXTERNAL_STATUS)
            {
                ws.status = "idle — click to connect".into();
            }
            self.spawn_workspace(&key, cx);
        }
    }
}

/// Feeds the job's events into the state. A worker that ends without `Finished` (panic,
/// closed channel) is finished here with an error, so `compacting` never sticks and paused
/// workspaces are resumed (spec §3).
pub(crate) async fn pump_job(
    this: gpui::WeakEntity<AppState>,
    cx: &mut gpui::AsyncApp,
    id: u64,
    mut rx: futures::channel::mpsc::UnboundedReceiver<JobEvent>,
) {
    let mut finished = false;
    while let Some(event) = rx.next().await {
        finished |= matches!(event, JobEvent::Finished(_));
        let alive = this.update(cx, |state, cx| {
            state.handle_storage_event(id, event, cx);
            cx.notify();
        });
        if alive.is_err() {
            return;
        }
    }
    if !finished {
        let _ = this.update(cx, |state, cx| {
            let lost = "Storage maintenance stopped without reporting a result.".to_owned();
            state.handle_storage_event(id, JobEvent::Finished(Err(lost)), cx);
            cx.notify();
        });
    }
}

#[cfg(test)]
#[path = "storage_maintenance_tests.rs"]
pub(crate) mod tests;
