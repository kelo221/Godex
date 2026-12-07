//! Phone sidebar refresh (REMOTE_CONTROL.md "Sidebar refresh"): the desktop
//! owns the workspace list. The phone fetches it again periodically,
//! reconciles its copy and warms the same workspaces the desktop warms.

use crate::app::store::AppState;
use crate::backend::workspace::{WorkspaceHandle, WorkspacePurpose};
use crate::remote::client::RemoteTarget;
use crate::remote::handshake::RemoteWorkspace;
use gpui::Context;
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// How often the phone fetches the desktop's workspace list again.
pub(super) const LIST_REFRESH: Duration = Duration::from_secs(30);

/// Display name and purpose of a desktop workspace on the phone.
fn remote_identity(remote: &RemoteWorkspace) -> (String, WorkspacePurpose) {
    if remote.purpose == "conversation" {
        ("Tasks".into(), WorkspacePurpose::Conversation)
    } else {
        (remote.display.clone(), WorkspacePurpose::Project)
    }
}

impl AppState {
    /// Whether the periodic list refresh should run now: paired, no fetch or
    /// offline retry running, not waiting for a new pairing link.
    pub(super) fn workspace_refresh_due(&self, now: Instant) -> bool {
        let phone = &self.phone_client;
        phone.enabled
            && phone.target.is_some()
            && !phone.list_in_flight
            && !phone.repair_required
            && phone.next_refresh.is_some_and(|due| now >= due)
    }

    pub(super) fn apply_remote_workspaces(
        &mut self,
        target: &RemoteTarget,
        list: Vec<RemoteWorkspace>,
        cx: &mut Context<Self>,
    ) {
        self.reconcile_remote_workspaces(target, list);
        self.phone_client.list_in_flight = false;
        self.phone_client.next_refresh = Some(Instant::now() + LIST_REFRESH);
        self.phone_client.status = format!("paired with {}", target.host);
        if self.active_workspace.is_none() {
            self.active_workspace = self
                .workspaces
                .iter()
                .find(|w| w.purpose == WorkspacePurpose::Project)
                .or(self.workspaces.first())
                .map(|w| w.key.clone());
            if let Some(key) = self.active_workspace.clone() {
                self.spawn_workspace(&key, cx);
            }
        }
        let targets = self.remote_warm_targets();
        Self::warm_in_background(targets, cx);
        cx.notify();
    }

    /// Make the phone's list match the desktop's, in the desktop's order.
    /// Cause of the stale phone sidebar: this used to add only new keys, so
    /// renames and removals on the desktop never reached the phone. Existing
    /// handles keep their connection; a workspace the desktop dropped is
    /// unloaded locally (never through the desktop's preferences), unless the
    /// user is in it or has unsent draft text there.
    pub(super) fn reconcile_remote_workspaces(
        &mut self,
        target: &RemoteTarget,
        list: Vec<RemoteWorkspace>,
    ) {
        let keep: HashSet<String> = self
            .workspaces
            .iter()
            .filter(|w| self.keeps_vanished_workspace(&w.key))
            .map(|w| w.key.clone())
            .collect();
        let mut previous = std::mem::take(&mut self.workspaces);
        let mut next: Vec<WorkspaceHandle> = Vec::with_capacity(list.len());
        for remote in list {
            if next.iter().any(|w| w.key == remote.key) {
                continue;
            }
            let (display, purpose) = remote_identity(&remote);
            match previous.iter().position(|w| w.key == remote.key) {
                Some(index) => {
                    let mut handle = previous.remove(index);
                    handle.display = display;
                    handle.purpose = purpose;
                    next.push(handle);
                }
                None => next.push(WorkspaceHandle::remote(
                    remote.key,
                    display,
                    purpose,
                    target.clone(),
                )),
            }
        }
        let gone: Vec<String> = previous
            .iter()
            .filter(|w| !keep.contains(&w.key))
            .map(|w| w.key.clone())
            .collect();
        next.append(&mut previous);
        self.workspaces = next;
        for key in gone {
            self.drop_workspace(&key);
            self.phone_client.warmed.remove(&key);
            self.push_log(format!("desktop no longer lists workspace {key}"));
        }
    }

    /// A workspace the desktop dropped stays while it is the active one (or
    /// holds the open session) or has unsent draft text.
    fn keeps_vanished_workspace(&self, key: &str) -> bool {
        if self.active_ws_key().as_deref() == Some(key) {
            return true;
        }
        let draft_key = format!("draft:{key}");
        let sessions: HashSet<&str> = self
            .ws(key)
            .map(|w| w.sessions.iter().map(|s| s.session_id.as_str()).collect())
            .unwrap_or_default();
        self.session_drafts.iter().any(|(owner, text)| {
            !text.trim().is_empty() && (*owner == draft_key || sessions.contains(owner.as_str()))
        })
    }

    /// The desktop's warm selection (`warm_targets`: Tasks, then open
    /// folders, never the active one), each at most once per pairing, so a
    /// refresh never keeps an agent alive against the idle reaper.
    pub(super) fn remote_warm_targets(&mut self) -> Vec<String> {
        let targets = self.warm_targets();
        let warmed = &mut self.phone_client.warmed;
        targets
            .into_iter()
            .filter(|key| warmed.insert(key.clone()))
            .collect()
    }
}

#[cfg(test)]
#[path = "phone_sync_tests.rs"]
mod tests;
