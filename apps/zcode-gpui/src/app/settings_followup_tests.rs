use crate::app::root::RootView;
use crate::app::settings::SettingsSection;
use crate::app::store::AppState;
use crate::app::test_support::{RUNTIME_TEST_LOCK, TestTargets};
use crate::backend::workspace::RouteSubscription;
use crate::conversation::model::{ConversationState, SessionEntry};
use crate::shared::preferences::{PreferenceChange, PreferenceOwner, Preferences};
use crate::shared::settings::load_settings_from_path;
use gpui::{MouseButton, TestApp, px, size};
use serde_json::{Value, json};
use std::sync::{Arc, mpsc};

#[test]
fn general_settings_show_the_mode_and_a_change_reaches_running_sessions() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("gpui-followup-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("setting.json");
    let mut app = TestApp::with_text_system_and_assets(
        Arc::new(gpui::NoopTextSystem::new()),
        Arc::new(ely_gpui_component::Assets),
    );
    app.update(|cx| {
        ely_gpui_component::init(cx);
        cx.set_global(TestTargets::default());
        Preferences::install_at(
            load_settings_from_path(&path),
            path.clone(),
            Arc::new(|| false),
            cx,
        );
    });
    let state = app.new_entity(AppState::for_test);
    let (tx, rx) = mpsc::channel();
    app.update_entity(&state, |s, _| {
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
        let mut conv = ConversationState {
            subscribed: true,
            ..Default::default()
        };
        // 已是默认 guide：打开窗口不应写入。
        conv.apply_snapshot(
            &json!({"revision":5,"control":{"phase":"running","canStop":true},
            "config":{"followupMode":"guide"}}),
        );
        conv.phase = "running".into();
        s.conversations.insert("s".into(), conv);
    });

    let mut window = app.open_window(|_, cx| RootView::new(state.clone(), cx));
    window.simulate_resize(size(px(1280.), px(820.)));
    window.update(|_, window, cx| window.bounds_changed(cx));
    window.draw();
    let gear = app.read(|cx| cx.global::<TestTargets>().0["open-settings"].center());
    window.simulate_click(gear, MouseButton::Left);
    window.draw();
    window.read(|v, _| assert!(v.settings.section == SettingsSection::General));
    assert!(app.read(|cx| {
        cx.global::<TestTargets>()
            .0
            .contains_key("settings-followup-mode")
    }));
    assert!(rx.try_recv().is_err(), "equal mode is not rewritten");

    app.update(|cx| Preferences::enqueue(PreferenceChange::FollowupMode("queue".into()), cx));
    app.run_until_parked();
    app.read(|cx| {
        let owner = cx.global::<PreferenceOwner>().0.read(cx);
        assert_eq!(owner.snapshot.followup_mode(), "queue");
    });
    assert_eq!(load_settings_from_path(&path).followup_mode(), "queue");
    let commands: Vec<Value> = rx
        .try_iter()
        .map(|line| serde_json::from_str(&line).unwrap())
        .collect();
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert_eq!(commands[0]["params"]["type"], "setFollowupMode");
    assert_eq!(commands[0]["params"]["payload"], json!({"mode":"queue"}));

    let bad = PreferenceChange::FollowupMode("startNow".into());
    assert!(bad.validate(&Default::default()).is_err());
    drop(window);
    std::fs::remove_dir_all(dir).unwrap();
}
