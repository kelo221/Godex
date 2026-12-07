//! A subagent whose transcript storage cleanup removed while its parent task was kept
//! (docs/superpowers/specs/2026-12-07-storage-retention-and-compaction.md §2.7). The
//! parent's agent card still offers "Open"; subscribing `conversation/<child>` then fails
//! with `fault.subscribe.sessionNotFound`. That is an expected state, not a failure: the
//! child view says the transcript is gone, with no error banner and no workspace error.

use crate::app::store::AppState;
use crate::backend::workspace::Pending;
use serde_json::Value;

/// The read-only child view's notice, in the UI language.
pub(crate) fn missing_transcript_notice() -> &'static str {
    crate::shared::i18n::label(
        "This subagent's transcript is no longer stored (removed by storage cleanup).",
        "该子智能体的记录已不再保存（已被存储清理删除）。",
    )
}

/// The CLI's structured reason (`cold-session-resume.ts`), carried in the error message.
const SESSION_NOT_FOUND: &str = "fault.subscribe.sessionNotFound";

impl AppState {
    /// Settles a child subscribe that failed because the session is gone; `false` leaves
    /// every other response to the general handler.
    pub(crate) fn handle_missing_transcript_response(
        &mut self,
        ws_key: &str,
        id: u64,
        error: &Option<Value>,
    ) -> bool {
        let Some(error) = error else {
            return false;
        };
        let Some(Pending::SubscribeConversation(sid)) =
            self.ws(ws_key).and_then(|ws| ws.pending.get(&id))
        else {
            return false;
        };
        // Only subagent children degrade this way; a missing top-level task keeps the
        // normal error path.
        if !self.child_owner.contains_key(sid) || !error.to_string().contains(SESSION_NOT_FOUND) {
            return false;
        }
        let sid = sid.clone();
        if let Some(ws) = self.ws_mut(ws_key) {
            ws.pending.remove(&id);
        }
        self.push_log(format!("subagent transcript {sid} is no longer stored"));
        let conversation = self.conversations.entry(sid).or_default();
        conversation.transcript_missing = true;
        conversation.subscribed = false;
        true
    }

    /// Whether the child view being shown has no stored transcript.
    pub(crate) fn viewing_child_transcript_missing(&self) -> bool {
        self.viewing_child
            .as_ref()
            .and_then(|sid| self.conversations.get(sid))
            .is_some_and(|c| c.transcript_missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::RUNTIME_TEST_LOCK;
    use gpui::TestApp;
    use serde_json::json;

    const NOT_FOUND: &str =
        "Session is not active and not persisted: child (fault.subscribe.sessionNotFound)";

    /// Sends a failed `conversation/<sid>` subscribe response through the normal
    /// response path and returns (transcript_missing, banners, workspace status).
    fn subscribe_fails(sid: &str, is_child: bool, message: &str) -> (bool, usize, String) {
        let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = TestApp::new();
        let state = app.new_entity(AppState::for_test);
        app.update_entity(&state, |s, cx| {
            let key = s.workspaces[0].key.clone();
            if is_child {
                s.child_owner
                    .insert(sid.into(), (key.clone(), "parent".into()));
                s.viewing_child = Some(sid.into());
            }
            let status_before = s.workspaces[0].status.clone();
            s.workspaces[0]
                .pending
                .insert(41, Pending::SubscribeConversation(sid.into()));
            s.handle_response(
                &key,
                41,
                None,
                Some(json!({ "code": -32000, "message": message })),
                cx,
            );
            assert!(s.workspaces[0].pending.is_empty(), "the request is settled");
            let status = s.workspaces[0].status.clone();
            (
                s.viewing_child_transcript_missing(),
                s.errors.len(),
                if status == status_before {
                    "unchanged".into()
                } else {
                    status
                },
            )
        })
    }

    #[test]
    fn a_removed_subagent_transcript_is_a_notice_not_an_error() {
        assert_eq!(
            subscribe_fails("child", true, NOT_FOUND),
            (true, 0, "unchanged".into())
        );
    }

    #[test]
    fn other_failures_keep_the_error_path() {
        let (missing, banners, _) = subscribe_fails(
            "child",
            true,
            "resume failed (fault.subscribe.resumeFailed)",
        );
        assert!(!missing);
        assert_eq!(banners, 1);
        let (missing, banners, _) = subscribe_fails("task", false, NOT_FOUND);
        assert!(!missing);
        assert_eq!(banners, 1);
    }
}
