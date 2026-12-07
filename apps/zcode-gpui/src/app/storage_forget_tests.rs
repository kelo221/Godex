use crate::app::storage_forget::{FORGET_CHUNK, FORGET_METHOD};
use crate::app::storage_maintenance::tests::{entry, with_state};
use crate::app::store::AppState;
use crate::app::test_support::RUNTIME_TEST_LOCK;
use crate::conversation::model::ConversationState;
use crate::conversation::msg_actions::ComposerIntent;
use gpui::{AppContext, TestApp, TestAppContext};
use serde_json::Value;

fn sent(rx: &std::sync::mpsc::Receiver<String>) -> Vec<Value> {
    rx.try_iter()
        .map(|line| serde_json::from_str(&line).unwrap())
        .collect()
}

#[test]
fn forget_is_sent_in_chunks_of_at_most_500_ids() {
    with_state(|s, cx, rx| {
        let ids: Vec<String> = (0..1200).map(|i| format!("task_{i}")).collect();
        s.apply_retention_report(&ids, cx);
        let requests = sent(rx);
        let sizes: Vec<usize> = requests
            .iter()
            .map(|r| {
                assert_eq!(r["method"], FORGET_METHOD);
                r["params"]["sessionIds"].as_array().unwrap().len()
            })
            .collect();
        assert_eq!(sizes, [FORGET_CHUNK, FORGET_CHUNK, 200]);
        let all: Vec<&str> = requests
            .iter()
            .flat_map(|r| r["params"]["sessionIds"].as_array().unwrap().iter())
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(all.len(), 1200);
        assert_eq!(all[0], "task_0");
        assert_eq!(all[1199], "task_1199");
    });
}

#[test]
fn a_starting_backend_gets_the_ids_once_it_is_ready() {
    with_state(|s, cx, _| {
        let key = s.workspaces[1].key.clone();
        s.workspaces[1].pumping = true; // spawned, storage not ready yet
        s.workspaces[1].sessions = vec![entry("old", "idle")];
        s.apply_retention_report(&["old".into()], cx);
        assert!(s.workspaces[1].sessions.is_empty());
        assert_eq!(s.storage.pending_forget[&key], vec!["old".to_owned()]);

        let (tx, rx) = std::sync::mpsc::channel();
        s.workspaces[1].inbound = Some(tx);
        s.workspaces[1].started = true;
        s.flush_pending_forget(&key, cx);
        let requests = sent(&rx);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0]["params"]["sessionIds"],
            serde_json::json!(["old"])
        );
        assert!(s.storage.pending_forget.is_empty());
        s.flush_pending_forget(&key, cx);
        assert!(rx.try_recv().is_err(), "the queue is sent once");
    });
}

#[gpui::test]
fn purging_the_open_task_lands_on_its_project_draft_like_a_delete(cx: &mut TestAppContext) {
    let state = cx.new(AppState::for_test);
    state.update(cx, |s, cx| {
        let key = s.workspaces[0].key.clone();
        s.workspaces[0].sessions = vec![entry("old", "idle"), entry("kept", "idle")];
        s.workspaces[0].pumping = true; // asleep: a send parks until it wakes
        s.active_workspace = Some(key.clone());
        s.active = Some("old".into());
        s.draft = false;
        s.conversations
            .insert("old".into(), ConversationState::default());
        s.session_drafts
            .insert(format!("draft:{key}"), "half typed".into());
        s.composer.update(cx, |c, _| c.set_text("parked text"));
        s.submit_composer(cx);
        assert!(s.waking_send.is_some());
        s.composer_intent = ComposerIntent::Rename {
            ws_key: key.clone(),
            sid: "old".into(),
        };

        s.apply_retention_report(&["old".into()], cx);
        assert_eq!(s.active, None);
        assert!(s.draft);
        assert_eq!(s.active_workspace.as_deref(), Some(key.as_str()));
        assert_eq!(s.composer_intent, ComposerIntent::Send);
        // The parked send gave up into the project draft that is now open.
        assert!(s.waking_send.is_none());
        let text = s.composer.read(cx).text().to_owned();
        assert!(
            text.contains("half typed") && text.contains("parked text"),
            "{text}"
        );
        assert!(!s.session_drafts.contains_key("old"));
        assert_eq!(s.workspaces[0].sessions.len(), 1);
    });
}

#[gpui::test]
fn an_edit_of_another_purged_task_falls_back_to_send(cx: &mut TestAppContext) {
    let state = cx.new(AppState::for_test);
    state.update(cx, |s, cx| {
        let key = s.workspaces[0].key.clone();
        s.active = Some("kept".into());
        s.draft = false;
        s.composer_intent = ComposerIntent::Edit {
            ws_key: key,
            sid: "old".into(),
            row_id: 1,
            entity_id: "e".into(),
        };
        s.apply_retention_report(&["old".into()], cx);
        assert_eq!(s.composer_intent, ComposerIntent::Send);
        assert_eq!(
            s.active.as_deref(),
            Some("kept"),
            "the open task stays open"
        );
    });
}

#[test]
fn removing_a_project_drops_its_queued_forgets() {
    with_state(|s, cx, _| {
        let key = s.workspaces[1].key.clone();
        s.workspaces[1].pumping = true;
        s.apply_retention_report(&["old".into()], cx);
        assert!(s.storage.pending_forget.contains_key(&key));
        s.drop_workspace(&key);
        assert!(s.storage.pending_forget.is_empty());
    });
}

#[test]
fn a_failed_forget_is_logged_with_its_workspace() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    let key = app.update_entity(&state, |s, cx| {
        let key = s.workspaces[0].key.clone();
        // Not connected: raw_query answers with an error right away.
        s.send_forget(&key, &["old".into()], cx);
        key
    });
    app.run_until_parked();
    app.read(|cx| {
        let log = &state.read(cx).log;
        assert!(
            log.iter().any(|line| line.contains("forget of 1 task(s)")
                && line.contains(&key)
                && line.contains("Not connected")),
            "{log:?}"
        );
    });
}
