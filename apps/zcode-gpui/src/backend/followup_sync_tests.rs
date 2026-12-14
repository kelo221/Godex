use crate::app::store::AppState;
use crate::backend::workspace::RouteSubscription;
use crate::conversation::model::{ConversationState, SessionEntry};
use gpui::{AppContext, TestAppContext};
use serde_json::{Value, json};
use std::sync::mpsc::Receiver;

fn running(followup: &str) -> ConversationState {
    let mut conv = ConversationState {
        subscribed: true,
        ..Default::default()
    };
    conv.apply_snapshot(
        &json!({"revision":3,"control":{"phase":"running","canStop":true},
        "config":{"followupMode":followup}}),
    );
    conv.phase = "running".into();
    conv
}

/// A top-level session `s` in the first workspace, subscribed and listed in the sidebar.
fn setup(s: &mut AppState, conv: ConversationState) -> Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let ws = &mut s.workspaces[0];
    ws.inbound = Some(tx);
    ws.started = true;
    ws.subscriptions.insert(
        "conversation/s".into(),
        RouteSubscription {
            id: "sub".into(),
            log_epoch: "e".into(),
        },
    );
    ws.sessions
        .push(SessionEntry::from_value(&json!({"sessionId":"s","title":"t"})).unwrap());
    s.conversations.insert("s".into(), conv);
    rx
}

fn sent(rx: &Receiver<String>) -> Vec<Value> {
    rx.try_iter()
        .map(|line| serde_json::from_str(&line).unwrap())
        .collect()
}

#[gpui::test]
fn running_session_gets_one_set_followup_mode(cx: &mut TestAppContext) {
    let state = cx.new(AppState::for_test);
    state.update(cx, |s, _| {
        let rx = setup(s, running("queue"));
        s.reconcile_followup_to("s", "guide");
        let commands = sent(&rx);
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0]["params"]["type"], "setFollowupMode");
        assert_eq!(commands[0]["params"]["payload"], json!({"mode":"guide"}));
        assert_eq!(commands[0]["params"]["baseRevision"], 3);
        // 同值请求未确认前不重发（含失败后的 resync），避免循环。
        s.reconcile_followup_to("s", "guide");
        assert!(sent(&rx).is_empty());
        // 投影确认后清除标记；之后被重置时再次写入。
        s.conversations.get_mut("s").unwrap().config.followup_mode = "guide".into();
        s.reconcile_followup_to("s", "guide");
        assert_eq!(s.conversations["s"].followup_requested, None);
        s.conversations.get_mut("s").unwrap().config.followup_mode = "queue".into();
        s.reconcile_followup_to("s", "guide");
        assert_eq!(sent(&rx).len(), 1);
    });
}

#[gpui::test]
fn a_failed_or_dropped_request_is_retried_once_on_the_next_run(cx: &mut TestAppContext) {
    let state = cx.new(AppState::for_test);
    state.update(cx, |s, cx| {
        let rx = setup(s, running("queue"));
        s.reconcile_followup_to("s", "guide");
        let request = sent(&rx).pop().unwrap();
        let key = s.workspaces[0].key.clone();
        // 拒绝回执：只记日志，不弹横幅；本次运行内不重发。
        let errors_before = s.errors.len();
        s.handle_response(
            &key,
            request["id"].as_u64().unwrap(),
            Some(json!({"status":"rejected","reasonCode":"guard.x"})),
            None,
            cx,
        );
        assert_eq!(
            s.errors.len(),
            errors_before,
            "background write shows no banner"
        );
        let _resync = sent(&rx);
        s.reconcile_followup_to("s", "guide");
        assert!(sent(&rx).is_empty(), "no retry within the same run");
        // 运行结束后标记清除，下一次运行再试一次（也覆盖后端重启丢弃未回执请求）。
        s.conversations.get_mut("s").unwrap().phase = "completedSuccess".into();
        s.reconcile_followup_to("s", "guide");
        assert_eq!(s.conversations["s"].followup_requested, None);
        s.conversations.get_mut("s").unwrap().phase = "running".into();
        s.reconcile_followup_to("s", "guide");
        let retry = sent(&rx);
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0]["params"]["type"], "setFollowupMode");
    });
}

#[gpui::test]
fn equal_idle_unlisted_or_phone_sessions_are_left_alone(cx: &mut TestAppContext) {
    let state = cx.new(AppState::for_test);
    state.update(cx, |s, _| {
        let rx = setup(s, running("guide"));
        s.reconcile_followup_to("s", "guide");
        assert!(sent(&rx).is_empty(), "already equal");

        let mut idle = running("queue");
        idle.phase = "completedSuccess".into();
        s.conversations.insert("s".into(), idle);
        s.reconcile_followup_to("s", "guide");
        assert!(sent(&rx).is_empty(), "idle");

        s.conversations.insert("s".into(), running("queue"));
        s.workspaces[0].sessions.clear();
        s.reconcile_followup_to("s", "guide");
        assert!(
            sent(&rx).is_empty(),
            "not a sidebar session (subagent child)"
        );

        s.workspaces[0]
            .sessions
            .push(SessionEntry::from_value(&json!({"sessionId":"s","title":"t"})).unwrap());
        s.phone_client.enabled = true;
        s.reconcile_followup_to("s", "guide");
        assert!(sent(&rx).is_empty(), "phone never writes");
    });
}

#[gpui::test]
fn unmirrored_config_is_not_guessed(cx: &mut TestAppContext) {
    let state = cx.new(AppState::for_test);
    state.update(cx, |s, _| {
        let mut conv = running("queue");
        conv.config.followup_mode.clear();
        let rx = setup(s, conv);
        s.reconcile_followup_to("s", "guide");
        assert!(sent(&rx).is_empty());
    });
}
