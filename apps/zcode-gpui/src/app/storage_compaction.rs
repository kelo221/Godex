//! Database compaction from GPUI (docs/superpowers/specs/
//! 2026-12-07-storage-retention-and-compaction.md §3 "Compaction" and "Detached compaction").
//!
//! - Refused while anything could still write to the DB or lose work: a maintenance job, a busy
//!   agent, a phone with a workspace open, an RPC or browser request in flight, or a backend
//!   that is still starting.
//! - The unloaded backends' processes must have exited before `VACUUM` starts (a killed child
//!   can hold its SQLite handle for a moment); a fixed sleep raced with slow exits.
//! - The compaction child is not tied to GPUI's lifetime, so its pid and OS creation time are
//!   recorded in a marker file. A GPUI started while that process still runs starts no backend
//!   until it has exited, or until the marker is older than [`MARKER_MAX_AGE`]
//!   (`storage_process_identity.rs` explains why the pid alone is not enough).

use crate::app::storage_maintenance::{PAUSED_STATUS, StorageJobKind};
use crate::app::storage_process_identity::identity_alive;
pub(crate) use crate::app::storage_process_identity::process_alive;
use crate::app::store::AppState;
use crate::shared::i18n::label;
use gpui::Context;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Status of local workspaces while a compaction left by an earlier GPUI still runs.
pub(crate) const EXTERNAL_STATUS: &str = "idle — compacting the database…";
const MARKER_FILE: &str = "gpui_storage_compaction.json";
/// A marker older than this is stale even if its pid runs (the pid was reused): the CLI's
/// compaction lease uses the same bound.
const MARKER_MAX_AGE: Duration = Duration::from_secs(6 * 60 * 60);
/// Clock skew tolerated for a marker's `startedAt`.
const MARKER_FUTURE_SLACK: Duration = Duration::from_secs(60);
/// How long compaction waits for unloaded backends to exit. A pid still alive after this is
/// left to the CLI, whose presence check then reports "busy" instead of vacuuming.
const EXIT_WAIT: Duration = Duration::from_secs(15);
const EXIT_POLL: Duration = Duration::from_millis(100);
const EXTERNAL_POLL: Duration = Duration::from_secs(2);

/// The marker's content, and `storage.external` while that compaction runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalCompaction {
    pub(crate) pid: u32,
    /// OS creation time of the child; absent in markers from before it was recorded and on
    /// platforms without one (macOS), where only the max age guards a reused pid.
    #[serde(default)]
    pub(crate) creation: Option<u64>,
    pub(crate) started_at: u64,
}

impl ExternalCompaction {
    /// Still the compaction that wrote the marker: same process and not older than
    /// [`MARKER_MAX_AGE`]. Checked on start and on every poll, so a pid reused while GPUI
    /// waits cannot hold the backends past the max age either.
    ///
    /// A `started_at` more than [`MARKER_FUTURE_SLACK`] ahead of the clock is rejected too:
    /// `saturating_sub` would make its age 0 forever (a clock set back after a marker was
    /// written, or a corrupt value), keeping the backends stopped (review 3 P3-2).
    pub(crate) fn still_running(&self, now_ms: u64) -> bool {
        self.started_at <= now_ms.saturating_add(MARKER_FUTURE_SLACK.as_millis() as u64)
            && now_ms.saturating_sub(self.started_at) < MARKER_MAX_AGE.as_millis() as u64
            && identity_alive(self.pid, self.creation)
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn marker_path() -> PathBuf {
    crate::shared::data_paths::paths()
        .data_root()
        .join(MARKER_FILE)
}

/// The compaction that still owns the DB, per the marker at `path`. A marker whose process
/// is gone, was reused (creation time differs, or it is this GPUI's own pid) or that is too
/// old to trust is deleted.
pub(crate) fn live_marker(path: &Path) -> Option<ExternalCompaction> {
    let text = std::fs::read_to_string(path).ok()?;
    let live = serde_json::from_str::<ExternalCompaction>(&text)
        .ok()
        .filter(|marker| marker.still_running(now_ms()));
    if live.is_none() {
        let _ = std::fs::remove_file(path);
    }
    live
}

pub(crate) fn write_marker(path: Option<&Path>, pid: u32, creation: Option<u64>) {
    let Some(path) = path else { return };
    let marker = ExternalCompaction {
        pid,
        creation,
        started_at: now_ms(),
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string(&marker) {
        let _ = std::fs::write(path, text);
    }
}

pub(crate) fn remove_marker(path: Option<&Path>) {
    if let Some(path) = path {
        let _ = std::fs::remove_file(path);
    }
}

/// Waits until none of `pids` runs, polling up to [`EXIT_WAIT`].
pub(crate) async fn wait_for_exit(pids: &[u32], cx: &mut gpui::AsyncApp) {
    let mut waited = Duration::ZERO;
    while waited < EXIT_WAIT && pids.iter().any(|pid| process_alive(*pid)) {
        cx.background_executor().timer(EXIT_POLL).await;
        waited += EXIT_POLL;
    }
}

impl AppState {
    /// Why compaction cannot start now, or `None`.
    pub(crate) fn compaction_blocker(&self) -> Option<&'static str> {
        if self.storage.job.is_some() || self.storage.external.is_some() {
            return Some(label(
                "Storage maintenance is already running.",
                "存储维护正在运行。",
            ));
        }
        for ws in &self.workspaces {
            if self.workspace_busy(&ws.key) {
                return Some(label(
                    "Wait until every agent has finished its work.",
                    "请等待所有 Agent 完成当前工作。",
                ));
            }
            if self.phone.has_open(&ws.key) {
                return Some(label(
                    "A phone has a project open. Close it on the phone first.",
                    "手机端打开了项目，请先在手机上关闭。",
                ));
            }
            if !ws.pending.is_empty() || self.browser.has_pending(&ws.key) {
                return Some(label(
                    "A request to an agent is still in flight. Try again in a moment.",
                    "仍有发给 Agent 的请求未完成，请稍后再试。",
                ));
            }
            if ws.pumping && !ws.started {
                return Some(label(
                    "An agent is still starting. Try again in a moment.",
                    "有 Agent 正在启动，请稍后再试。",
                ));
            }
        }
        None
    }

    pub(crate) fn start_compaction(&mut self, cx: &mut Context<Self>) {
        if let Some(reason) = self.compaction_blocker() {
            self.storage.error = Some(reason.to_owned());
            cx.notify();
            return;
        }
        let keys: Vec<String> = self
            .workspaces
            .iter()
            .filter(|ws| ws.started || ws.inbound.is_some())
            .map(|ws| ws.key.clone())
            .collect();
        let mut pids = Vec::new();
        for key in &keys {
            pids.extend(self.ws(key).and_then(|ws| ws.process_id));
            self.unload_workspace(key);
            if let Some(ws) = self.ws_mut(key) {
                ws.status = PAUSED_STATUS.into();
            }
        }
        self.storage.paused = keys;
        self.start_storage_job(StorageJobKind::Compaction, vec!["compact".into()], pids, cx);
    }

    /// A compaction left running by an earlier GPUI owns the DB: keep every backend stopped
    /// (spawns are deferred by `defer_spawn`) and start them once its process has exited.
    pub(crate) fn watch_external_compaction(&mut self, cx: &mut Context<Self>) {
        let Some(external) = self.storage.external else {
            return;
        };
        self.push_log(format!(
            "database compaction (pid {}) from an earlier run is still active; agents wait",
            external.pid
        ));
        for ws in &mut self.workspaces {
            if !ws.started && !ws.pumping {
                ws.status = EXTERNAL_STATUS.into();
            }
        }
        cx.spawn(async move |this, cx| {
            while external.still_running(now_ms()) {
                cx.background_executor().timer(EXTERNAL_POLL).await;
            }
            let _ = this.update(cx, |state, cx| state.external_compaction_ended(cx));
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn external_compaction_ended(&mut self, cx: &mut Context<Self>) {
        self.storage.external = None;
        remove_marker(self.storage.marker.as_deref());
        for ws in &mut self.workspaces {
            if ws.status == EXTERNAL_STATUS {
                ws.status = "idle — click to connect".into();
            }
        }
        self.push_log("earlier database compaction finished; starting agents".into());
        self.resume_paused_workspaces(cx);
        self.refresh_storage_stats(cx);
        cx.notify();
    }
}

#[cfg(test)]
#[path = "storage_compaction_tests.rs"]
mod tests;
