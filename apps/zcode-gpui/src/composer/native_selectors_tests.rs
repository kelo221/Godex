use crate::app::{
    root::RootView,
    settings::SettingsSection,
    store::AppState,
    test_support::{RUNTIME_TEST_LOCK, TestLabels, TestTargets},
};
use crate::composer::catalog::WorkspaceConfig;
use crate::shared::i18n::label;
use gpui::{MouseButton, TestApp, px, size};
use serde_json::json;
use std::sync::Arc;

#[test]
fn native_controls_keep_legacy_choices_isolated_and_offer_agy_without_chatgpt() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::with_text_system_and_assets(
        Arc::new(gpui::NoopTextSystem::new()),
        Arc::new(ely_gpui_component::Assets),
    );
    app.update(|cx| {
        ely_gpui_component::init(cx);
        cx.set_global(TestTargets::default());
        cx.set_global(TestLabels::default());
        crate::shared::preferences::Preferences::install_at(
            Default::default(),
            std::env::temp_dir().join(uuid::Uuid::now_v7().to_string()),
            Arc::new(|| false),
            cx,
        );
    });
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, _| {
        let key = s.workspaces[0].key.clone();
        s.active_workspace = Some(key.clone());
        let mut catalog = WorkspaceConfig::default();
        catalog.apply_state(
            &json!({"configOptions":[{"id":"model","currentValue":"old/test",
            "options":[{"value":"old/test","name":"Legacy","modelThoughtLevels":["low"]}]}]}),
        );
        s.workspace_configs.insert(key, catalog);
        s.ui_model_value = Some("old/test".into());
        s.ui_thought = Some("low".into());
        s.native.test_catalog();
    });
    let mut window = app.open_window(|_, cx| RootView::new(state.clone(), cx));
    window.simulate_resize(size(px(1280.), px(820.)));
    window.update(|_, window, cx| window.bounds_changed(cx));
    window.draw();
    app.read(|cx| {
        let t = &cx.global::<TestTargets>().0;
        assert!(t.contains_key("codex-mode"));
        assert!(!t.contains_key("mode-menu"));
        assert!(!t.contains_key("model-menu-row"));
    });

    let choose = |app: &mut TestApp,
                  window: &mut gpui::TestAppWindow<RootView>,
                  target: &str,
                  steps: usize| {
        let bounds = app.read(|cx| cx.global::<TestTargets>().0[target]);
        window.simulate_click(bounds.center(), MouseButton::Left);
        window.draw();
        for _ in 0..steps {
            window.simulate_keystroke("down");
            window.draw();
        }
        window.simulate_keystroke("enter");
        window.draw();
        window.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        window.draw();
    };

    use godex_codex_bridge::ChatMode::{Ask, AutoReview, FullAccess};
    let ask = label("Ask for approval", "请求批准");
    let automatic = label("Approve for me", "代我批准");
    let full = label("Full access", "完全访问");
    let read = label("Read only", "只读");
    for (clicks, expected, visible) in [
        (&[][..], (false, Ask), ask),
        (
            &["codex-mode", "approve-auto"],
            (false, AutoReview),
            automatic,
        ),
        (
            &["codex-mode", "approve-full"],
            (false, AutoReview),
            automatic,
        ),
        (&["cancel-full"], (false, AutoReview), automatic),
        (
            &["codex-mode", "approve-full", "confirm-full"],
            (false, FullAccess),
            full,
        ),
        (&["codex-plan"], (true, FullAccess), read),
        (&["codex-plan"], (false, FullAccess), full),
        (&["codex-mode", "approve-ask"], (false, Ask), ask),
    ] {
        for target in clicks {
            let bounds = app.read(|cx| cx.global::<TestTargets>().0[*target]);
            app.update(|cx| cx.set_global(TestTargets::default()));
            window.simulate_click(bounds.center(), MouseButton::Left);
            window.draw();
            window.draw();
        }
        app.read(|cx| {
            let s = state.read(cx);
            assert_eq!(s.native_mode(), expected);
            assert_eq!(cx.global::<TestLabels>().0["codex-mode"], visible);
            assert!(!s.ui_plan);
            assert!(s.ui_mode.is_none());
        });
    }

    // 离开草稿后，旧确认按钮不能给新的会话授予权限。
    for target in ["codex-mode", "approve-full"] {
        let bounds = app.read(|cx| cx.global::<TestTargets>().0[target]);
        window.simulate_click(bounds.center(), MouseButton::Left);
        window.draw();
        window.draw();
    }
    let old = app.read(|cx| cx.global::<TestTargets>().0["confirm-full"]);
    app.update(|cx| cx.set_global(TestTargets::default()));
    app.update_entity(&state, |s, cx| {
        s.navigation_generation += 1;
        cx.notify();
    });
    window.draw();
    app.read(|cx| assert!(!cx.global::<TestTargets>().0.contains_key("confirm-full")));
    window.simulate_click(old.center(), MouseButton::Left);
    window.draw();
    app.read(|cx| assert_eq!(state.read(cx).native_mode(), (false, Ask)));

    choose(&mut app, &mut window, "codex-mode", 2);
    app.read(|cx| assert_eq!(state.read(cx).native_mode(), (false, AutoReview)));
    choose(&mut app, &mut window, "codex-mode", 1);
    app.read(|cx| assert_eq!(state.read(cx).native_mode(), (false, Ask)));
    app.update(|cx| cx.set_global(TestTargets::default()));
    window.draw();
    choose(&mut app, &mut window, "codex-mode", 3);
    app.read(|cx| {
        assert!(cx.global::<TestTargets>().0.contains_key("confirm-full"));
        assert_eq!(state.read(cx).native_mode(), (false, Ask));
    });
    window.simulate_keystroke("escape");
    window.draw();
    app.read(|cx| assert_eq!(state.read(cx).native_mode(), (false, Ask)));

    // Choose Beta (second) and then High (its first supported effort).
    for (target, steps, expected) in [("codex-model", 2, "medium"), ("codex-effort", 1, "high")] {
        choose(&mut app, &mut window, target, steps);
        app.read(|cx| {
            let s = state.read(cx);
            assert_eq!(s.native.selected(), Some(("beta", Some(expected))));
            assert_eq!(s.ui_model_value.as_deref(), Some("old/test"));
            assert_eq!(s.ui_thought.as_deref(), Some("low"));
        });
    }

    app.update(|cx| cx.set_global(TestTargets::default()));
    app.update_entity(&state, |s, cx| {
        s.native.test_signed_out();
        s.native.agy.models = vec![("test-agy".into(), "Test variant".into())];
        s.native.agy.selected = Some("test-agy".into());
        assert!(!s.native.agy.delegate);
        assert!(!s.uses_agy());
        cx.notify();
    });
    window.draw();
    choose(&mut app, &mut window, "codex-model", 1);
    app.read(|cx| {
        let s = state.read(cx);
        assert!(s.uses_agy());
        assert!(s.native.signed_out());
        assert!(!s.native.agy.delegate);
        assert!(!cx.global::<TestTargets>().0.contains_key("codex-effort"));
        assert!(cx.global::<TestTargets>().0.contains_key("agy-plan"));
    });
    app.update_entity(&state, |s, cx| {
        s.native.test_catalog();
        cx.notify();
    });
    window.draw();
    choose(&mut app, &mut window, "codex-model", 1);
    app.read(|cx| {
        let s = state.read(cx);
        assert!(!s.uses_agy());
        assert_eq!(s.native.selected(), Some(("alpha", Some("low"))));
        assert_eq!(s.native.agy.selected.as_deref(), Some("test-agy"));
    });
    choose(&mut app, &mut window, "codex-model", 3);
    app.read(|cx| assert!(state.read(cx).uses_agy()));

    app.update(|cx| cx.set_global(TestTargets::default()));
    app.update_entity(&state, |s, cx| {
        s.active = Some("legacy".into());
        s.draft = false;
        s.conversations.insert("legacy".into(), Default::default());
        cx.notify();
    });
    window.draw();
    app.read(|cx| {
        let t = &cx.global::<TestTargets>().0;
        assert!(t.contains_key("legacy-gcode"));
        assert!(t.contains_key("mode-menu"));
        assert!(t.contains_key("model-menu-row"));
        assert!(!t.contains_key("codex-model"));
        assert!(!t.contains_key("codex-mode"));
    });

    app.update(|cx| cx.set_global(TestTargets::default()));
    app.update_entity(&state, |s, cx| {
        s.active = None;
        s.draft = true;
        s.native = Default::default();
        s.native.enabled = true;
        cx.notify();
    });
    window.draw();
    let account = app.read(|cx| {
        let t = &cx.global::<TestTargets>().0;
        assert!(!t.contains_key("model-menu-row"));
        assert!(!t.contains_key("codex-model"));
        t["codex-account"]
    });
    window.simulate_click(account.center(), MouseButton::Left);
    window.update(|view, _, _| {
        assert!(view.settings.open);
        assert_eq!(view.settings.section, SettingsSection::Models);
    });
    window.draw();
    app.read(|cx| {
        let t = &cx.global::<TestTargets>().0;
        assert!(t.contains_key("agy-refresh"));
        assert!(!t.contains_key("agy-delegate"));
    });

    // Fixture results arrive independently of ChatGPT authentication.
    app.update_entity(&state, |s, cx| {
        s.native.test_signed_out();
        let agy = &mut s.native.agy;
        agy.models = vec![("a".into(), "First".into()), ("b".into(), "Second".into())];
        agy.quota = vec![
            ("First".into(), 45, Some("2099-01-01T22:17:00Z".into())),
            ("Second".into(), 0, None),
        ];
        assert!(agy.select("a"));
        cx.notify();
    });
    window.draw();
    let toggle = app.read(|cx| cx.global::<TestTargets>().0["agy-delegate"].center());
    window.simulate_click(toggle, MouseButton::Left);
    window.draw();
    let model = app.read(|cx| {
        assert!(state.read(cx).native.agy.delegate);
        cx.global::<TestTargets>().0["agy-model"].center()
    });
    window.simulate_click(model, MouseButton::Left);
    window.simulate_keystroke("end");
    window.simulate_keystroke("enter");
    app.read(|cx| {
        let s = state.read(cx);
        assert_eq!(s.native.agy.model(), Some("b"));
        assert!(!s.native.agy.delegate);
        assert!(!s.uses_agy());
    });
}

#[test]
fn cache_timer_counts_from_message_time_and_stops_at_thirty_minutes() {
    use super::cache_seconds;
    let at = 2_000_000;
    assert_eq!(cache_seconds(at, at - 1), 1800);
    assert_eq!(cache_seconds(at, at), 1800);
    assert_eq!(cache_seconds(at, at + 1000), 1799);
    assert_eq!(cache_seconds(at, at + 1_799_999), 1);
    assert_eq!(cache_seconds(at, at + 1_800_000), 0);
    assert_eq!(cache_seconds(at, u64::MAX), 0);
}

#[test]
fn cache_timer_uses_selected_chat_and_ignores_tool_activity() {
    use crate::conversation::model::{ConversationState, Row};
    let mut c = ConversationState::default();
    assert_eq!(super::cache_anchor(&c, false), None);
    c.rows.insert(
        1,
        Row::UserInput {
            row_id: 1,
            entity_id: "1".into(),
            text: "hello".into(),
            can_edit: false,
            origin: "realUser".into(),
            created_at: Some(100),
            attachments: vec![],
        },
    );
    assert_eq!(super::cache_anchor(&c, false), Some(100));
    c.rows.insert(
        2,
        Row::AssistantText {
            row_id: 2,
            entity_id: "2".into(),
            text: "reply".into(),
            state: "complete".into(),
            can_retry: false,
            created_at: Some(200),
        },
    );
    c.rows.insert(
        3,
        Row::Reasoning {
            row_id: 3,
            text: String::new(),
            duration_ms: Some(1000),
        },
    );
    assert_eq!(super::cache_anchor(&c, false), Some(200));
    assert_eq!(super::cache_anchor(&c, true), None);
}
