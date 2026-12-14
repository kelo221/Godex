use super::*;
use crate::app::store::AppState;
use crate::app::test_support::{RUNTIME_TEST_LOCK, TestTargets};
use crate::conversation::model::ConversationState;
use crate::conversation::subagent_directory::DirectoryAgent;
use crate::conversation::subagents::{RunningSubagent, SubagentsState};
use crate::shared::{preferences::Preferences, settings::AppSettings};
use gpui::{MouseButton, TestApp, size};
use std::sync::Arc;

fn populate(state: &mut AppState, cx: &mut Context<AppState>) {
    let workspace = &mut state.workspaces[0];
    state.active_workspace = Some(workspace.key.clone());
    state.active = Some("root".into());
    let mut root = ConversationState {
        subagents: Some(SubagentsState {
            running: vec![RunningSubagent {
                child_session_id: "worker".into(),
                title: "Check changes".into(),
                subagent_type: "worker".into(),
                status: "running".into(),
                model: Some("example/live-model".into()),
                ..Default::default()
            }],
            ..Default::default()
        }),
        ..Default::default()
    };
    root.config.model = "main-model".into();
    root.config.thought = "main-effort".into();
    state.conversations.insert("root".into(), root);
    workspace
        .subagent_directories
        .entry("worker".into())
        .or_default()
        .running
        .push(DirectoryAgent {
            child_session_id: "leaf".into(),
            agent_id: None,
            tool_call_id: None,
            subagent_type: "Explore".into(),
            title: "Inspect fixtures".into(),
            summary: None,
            status: "blocked".into(),
            started_at: None,
            ended_at: None,
        });
    state.composer.update(cx, |c, _| c.set_text("draft"));
}

#[test]
fn completed_parents_keep_blocked_and_failed_children_visible() {
    let mut parent = Agent {
        status: "success".into(),
        children: vec![Agent::default()],
        ..Default::default()
    };
    for status in ["running", "blocked", "failed", "lost"] {
        parent.children[0].status = status.into();
        assert!(!parent.routine());
    }
    parent.children[0].status = "completed".into();
    assert!(parent.routine());
}

#[test]
fn nested_details_preserve_the_main_composer_and_back_goes_one_level() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::with_text_system_and_assets(
        Arc::new(gpui::NoopTextSystem::new()),
        Arc::new(ely_gpui_component::Assets),
    );
    app.update(|cx| {
        ely_gpui_component::init(cx);
        cx.set_global(TestTargets::default());
        Preferences::install_at(
            AppSettings::default(),
            std::env::temp_dir().join(uuid::Uuid::now_v7().to_string()),
            Arc::new(|| true),
            cx,
        );
    });
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, populate);
    let mut window = app.open_window(|window, cx| {
        window.focus(&state.read(cx).composer.read(cx).focus.clone(), cx);
        let mut view = RootView::new(state.clone(), cx);
        view.dock_open = true;
        view.dock_tab = super::super::DockTab::Agents;
        view
    });
    window.simulate_resize(size(px(1500.), px(900.)));
    window.update(|_, window, cx| window.bounds_changed(cx));
    for (target, child) in [
        ("inspect-worker", Some("worker")),
        ("inspect-leaf", Some("leaf")),
        ("agent-detail-back", Some("worker")),
        ("agent-detail-back", None),
    ] {
        app.update(|cx| cx.global_mut::<TestTargets>().0.clear());
        window.draw();
        let center = app.read(|cx| cx.global::<TestTargets>().0[target].center());
        window.simulate_click(center, MouseButton::Left);
        window.read(|v, cx| {
            assert_eq!(
                v.agent_dock.selected.as_ref().map(|(_, id)| id.as_str()),
                child
            );
            let s = v.state.read(cx);
            assert_eq!(s.active.as_deref(), Some("root"));
            assert!(s.viewing_child.is_none());
            assert_eq!(s.composer.read(cx).text(), "draft");
        });
    }
}

#[gpui::test]
fn model_projection_never_inherits_a_main_selection(cx: &mut gpui::TestAppContext) {
    let state = cx.new(AppState::for_test);
    state.update(cx, |s, cx| {
        populate(s, cx);
        let workspace = s.active_ws_key().unwrap();
        let agents = project(s, &workspace, "root");
        let worker = &agents[0];
        assert_eq!(worker.actual.as_deref(), Some("example/live-model"));
        assert!(worker.selected.is_none());
        assert!(worker.effort.is_none());
        assert!(!worker.children[0].routine());
        s.child_owner
            .insert("worker".into(), (workspace.clone(), "root".into()));
        let config = &mut s.conversations.entry("worker".into()).or_default().config;
        config.model = "selected-model".into();
        config.thought = "high".into();
        let agents = project(s, &workspace, "root");
        assert_eq!(agents[0].selected.as_deref(), Some("selected-model"));
        assert_eq!(agents[0].effort.as_deref(), Some("high"));
        assert!(agents[0].children[0].selected.is_none());
        let mut dock = AgentDock::default();
        dock.sync(&workspace, "root");
        dock.selected = Some(("root".into(), "worker".into()));
        dock.sync(&workspace, "different");
        assert!(dock.selected.is_none());
    });
}

#[test]
fn native_workers_are_scoped_and_distinct() {
    let mut c = ConversationState::default();
    for (row_id, status) in [(1, "running"), (2, "completed"), (3, "failed")] {
        c.rows.insert(
            row_id,
            crate::conversation::model::Row::Subagent {
                row_id,
                subagent_type: "Explorer · Antigravity · neon".into(),
                status: status.into(),
                summary_text: "Review".into(),
                parent_tool_call_id: None,
                child_session_id: None,
                work_id: None,
                backgrounded: false,
                started_at: None,
            },
        );
    }
    let agents = model::native_agents("godex-codex:one", &c);
    assert_eq!(agents.len(), 3);
    assert_eq!(agents.iter().filter(|a| a.live()).count(), 1);
    assert_eq!(agents.iter().filter(|a| a.in_history()).count(), 2);
    assert_eq!(agents.iter().filter(|a| a.failed()).count(), 1);
    for status in [
        "waiting",
        "blocked",
        "running",
        "lost",
        "error",
        "cancelled",
    ] {
        let agent = Agent {
            status: status.into(),
            native_row: Some(3),
            ..Default::default()
        };
        assert_eq!(agent.in_history(), !agent.live());
    }
    let progress = c.worker_progress.entry(1).or_default();
    for step in [
        "invoke_subagent",
        "invoke_subagent",
        "read_file",
        "invoke_subagent",
    ] {
        progress.update(step.into(), String::new());
    }
    assert_eq!(
        progress.activity_lines(),
        ["invoke_subagent ×2", "read_file", "invoke_subagent"]
    );
    assert_ne!(agents[0].child, agents[1].child);
    assert!(
        agents
            .iter()
            .all(|a| a.parent == "godex-codex:one" && a.stop.is_none())
    );
}
