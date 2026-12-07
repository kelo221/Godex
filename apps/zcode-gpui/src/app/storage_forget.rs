//! What GPUI does with a retention report (docs/superpowers/specs/
//! 2026-12-07-storage-retention-and-compaction.md §2.6): the purged task roots leave every
//! local mirror, and each backend's `sessions-index` is told to forget them.
//!
//! - `forget` goes out in chunks of [`FORGET_CHUNK`] IDs so no single request holds a backend's
//!   event loop; a failed chunk is logged with its workspace (an older CLI without the method
//!   included) instead of being dropped silently.
//! - A backend that is still starting may publish a `sessions-index` seeded before the purge,
//!   so its IDs are queued and sent as soon as it reports ready (`flush_pending_forget`).
//! - The composer must not keep pointing at a purged task: the same cleanup as a user delete
//!   (`msg_actions.rs` `remove_session`) runs here, see [`AppState::leave_purged_sessions`].

use crate::app::store::AppState;
use crate::conversation::msg_actions::ComposerIntent;
use gpui::Context;
use serde_json::json;
use std::collections::HashSet;

pub(crate) const FORGET_METHOD: &str = "v4/storage/sessionData/forget";
pub(crate) const FORGET_CHUNK: usize = 500;

impl AppState {
    pub(crate) fn apply_retention_report(&mut self, ids: &[String], cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        let purged: HashSet<&str> = ids.iter().map(String::as_str).collect();
        // The open task's project, read before its entry leaves `ws.sessions`.
        let active_ws = self
            .active
            .as_deref()
            .filter(|sid| purged.contains(sid))
            .and_then(|sid| {
                self.workspaces
                    .iter()
                    .find(|ws| ws.sessions.iter().any(|entry| entry.session_id == sid))
                    .map(|ws| ws.key.clone())
            });
        for ws in &mut self.workspaces {
            ws.sessions
                .retain(|entry| !purged.contains(entry.session_id.as_str()));
        }
        for id in ids {
            self.conversations.remove(id);
            self.session_drafts.remove(id);
            self.draft_submission_overrides.remove(id);
            self.recovered_attachments.remove(id);
        }
        self.child_owner.retain(|child, (_, parent)| {
            !purged.contains(parent.as_str()) && !purged.contains(child.as_str())
        });
        self.leave_purged_sessions(&purged, active_ws, cx);
        self.sidebar_cache.forget_sessions(&purged);

        let keys: Vec<(String, bool)> = self
            .workspaces
            .iter()
            .filter_map(|ws| {
                if ws.started && ws.inbound.is_some() {
                    Some((ws.key.clone(), true))
                } else if ws.pumping && !ws.started {
                    Some((ws.key.clone(), false))
                } else {
                    None
                }
            })
            .collect();
        for (key, started) in keys {
            if started {
                self.send_forget(&key, ids, cx);
            } else {
                self.storage
                    .pending_forget
                    .entry(key)
                    .or_default()
                    .extend(ids.iter().cloned());
            }
        }
    }

    /// Mirrors a user delete (`remove_session`) for purged tasks the UI still points at
    /// (review 2 P2-2): an Edit/Rename intent on one falls back to Send; the open one is
    /// replaced by its project's new-chat draft; a held queue confirmation for one is
    /// dropped; and a send parked while its agent wakes is given up with its text moved to
    /// the project's new-chat draft, because the conversation it waits for will never load.
    fn leave_purged_sessions(
        &mut self,
        purged: &HashSet<&str>,
        active_ws: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let intent_targets_purged = matches!(
            &self.composer_intent,
            ComposerIntent::Edit { sid, .. } | ComposerIntent::Rename { sid, .. }
                if purged.contains(sid.as_str())
        );
        if intent_targets_purged {
            self.composer_intent = ComposerIntent::Send;
        }
        if self
            .active
            .as_deref()
            .is_some_and(|sid| purged.contains(sid))
        {
            self.active = None;
            self.viewing_child = None;
            self.draft = true;
            self.composer_intent = ComposerIntent::Send;
            if let Some(key) = active_ws.or_else(|| self.active_workspace.clone()) {
                self.active_workspace = Some(key.clone());
                self.restore_draft(&format!("draft:{key}"), cx);
            }
        }
        if self
            .held_confirmation
            .as_ref()
            .is_some_and(|held| purged.contains(held.session.as_str()))
        {
            self.held_confirmation = None;
        }
        self.give_up_waking_send_for_purged(purged, cx);
        cx.notify();
    }

    /// Sends `forget` for `ids` to one started backend, [`FORGET_CHUNK`] at a time.
    pub(crate) fn send_forget(&mut self, key: &str, ids: &[String], cx: &mut Context<Self>) {
        for chunk in ids.chunks(FORGET_CHUNK) {
            let reply = self.raw_query(key, FORGET_METHOD, json!({ "sessionIds": chunk }));
            let key = key.to_owned();
            let count = chunk.len();
            cx.spawn(async move |this, cx| {
                let error = match reply.await {
                    Ok(Ok(_)) => return,
                    Ok(Err(error)) => error,
                    Err(_) => "connection closed before a reply".to_owned(),
                };
                let _ = this.update(cx, |state, _| {
                    state.push_log(format!(
                        "storage cleanup: forget of {count} task(s) on {key} failed: {error}"
                    ));
                });
            })
            .detach();
        }
    }

    /// Called when a backend reports ready: sends the IDs queued while it was starting.
    pub(crate) fn flush_pending_forget(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(ids) = self.storage.pending_forget.remove(key) {
            self.send_forget(key, &ids, cx);
        }
    }
}

#[cfg(test)]
#[path = "storage_forget_tests.rs"]
mod tests;
