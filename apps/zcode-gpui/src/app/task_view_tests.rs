use super::*;
use crate::app::test_support::{RUNTIME_TEST_LOCK, TestTargets};
use crate::conversation::model::ConversationState;
use crate::shared::preferences::Preferences;
use gpui::{MouseButton, TestApp, TestAppWindow, size};
use serde_json::json;
use std::sync::Arc;

fn click(app: &mut TestApp, window: &mut TestAppWindow<RootView>, id: &str) {
    app.update(|cx| cx.global_mut::<TestTargets>().0.clear());
    window.draw();
    let target = app.read(|cx| cx.global::<TestTargets>().0[id].center());
    window.simulate_click(target, MouseButton::Left);
    window.draw();
}

#[test]
fn plan_and_child_updates_survive_an_empty_snapshot_in_the_next_request() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, cx| {
        let ws = s.workspaces[0].key.clone();
        s.active_workspace = Some(ws.clone());
        s.active = Some("session".into());
        s.draft = false;
        s.conversations
            .insert("session".into(), ConversationState::default());
        let frame = json!({"deltas":[{"op":"state.updated","patch":{
            "plan":{"updatedAt":10,"items":[{"content":"Build","status":"completed"}]},
            "subagents":{"revision":1,"childSessionIds":["child"],"running":[
                {"childSessionId":"child","title":"Explorer","todos":[
                    {"content":"Check the route","status":"in_progress"}
                ]}
            ]}
        }}]});
        for _ in 0..2 {
            s.conversations
                .get_mut("session")
                .unwrap()
                .apply_deltas(frame["deltas"].as_array().unwrap());
            s.task_frame(&ws, "session", &frame, false, cx);
        }
        let snapshot = json!({"snapshot":{"plan":null,"subagents":null}});
        s.conversations
            .get_mut("session")
            .unwrap()
            .apply_snapshot(&snapshot["snapshot"]);
        s.task_frame(&ws, "session", &snapshot, true, cx);
        let board = s.task_board().unwrap();
        assert_eq!(board.items.len(), 2);
        assert!(board.needs_review && board.items[0].done && !board.items[1].active);
        let mut payload = json!({"text":"Continue"});
        assert!(s.attach_task_context(&ws, "session", &mut payload, cx));
        assert_eq!(payload["text"], "Continue");
        assert_eq!(
            payload["genUiContext"][0]["state"]["remaining"],
            json!([{"task":"Check the route","assignedTo":"Explorer"}])
        );
    });
}

#[test]
fn task_controls_keep_edits_scoped_and_leave_the_chat_draft_alone() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut app = TestApp::with_text_system_and_assets(
        Arc::new(gpui::NoopTextSystem::new()),
        Arc::new(ely_gpui_component::Assets),
    );
    app.update(|cx| {
        ely_gpui_component::init(cx);
        cx.set_global(TestTargets::default());
        Preferences::install_at(
            Default::default(),
            dir.path().join("setting.json"),
            Arc::new(|| false),
            cx,
        );
    });
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, cx| {
        s.active_workspace = Some(s.workspaces[0].key.clone());
        s.active = Some("session".into());
        s.draft = false;
        for id in ["session", "other"] {
            s.conversations
                .insert(id.into(), ConversationState::default());
        }
        s.composer.update(cx, |c, _| c.set_text("unsent draft"));
    });
    let mut window = app.open_window(|_, cx| RootView::new(state.clone(), cx));
    window.update(|view, _, cx| {
        view.dock_open = true;
        view.dock_tab = crate::app::dock::DockTab::Tasks;
        cx.notify();
    });
    window.simulate_resize(size(px(1320.), px(900.)));
    window.update(|_, window, cx| window.bounds_changed(cx));
    click(&mut app, &mut window, "task-add");
    window.simulate_input("First");
    window.simulate_keystroke("enter");
    click(&mut app, &mut window, "task-add");
    window.simulate_input("Second");
    click(&mut app, &mut window, "task-save");
    click(&mut app, &mut window, "task-up-1");
    window.read(|view, cx| {
        assert_eq!(
            view.state.read(cx).task_board().unwrap().items[0].text,
            "Second"
        )
    });
    click(&mut app, &mut window, "task-edit-0");
    window.simulate_input("Revised");
    click(&mut app, &mut window, "task-panel");
    app.update_entity(&state, |s, cx| {
        s.active = Some("other".into());
        cx.notify();
    });
    window.draw();
    window.read(|view, cx| assert!(view.state.read(cx).task_board().unwrap().items.is_empty()));
    app.update_entity(&state, |s, cx| {
        s.active = Some("session".into());
        cx.notify();
    });
    click(&mut app, &mut window, "task-panel");
    click(&mut app, &mut window, "task-save");
    click(&mut app, &mut window, "task-toggle-0");
    click(&mut app, &mut window, "task-remove-1");
    click(&mut app, &mut window, "task-add");
    window.simulate_input("Discard me");
    window.simulate_keystroke("escape");
    window.read(|view, cx| {
        let state = view.state.read(cx);
        let board = state.task_board().unwrap();
        assert_eq!(board.items.len(), 1);
        assert_eq!(board.items[0].text, "Revised");
        assert!(board.items[0].done);
        assert!(view.task_editors.is_empty());
        assert_eq!(state.composer.read(cx).text(), "unsent draft");
    });
}
