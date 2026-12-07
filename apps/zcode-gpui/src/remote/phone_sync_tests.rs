use crate::app::{store::AppState, test_support::RUNTIME_TEST_LOCK};
use crate::backend::workspace::WorkspacePurpose;
use crate::remote::client::RemoteTarget;
use crate::remote::handshake::RemoteWorkspace;
use gpui::TestApp;
use std::collections::HashSet;
use std::time::{Duration, Instant};

fn target() -> RemoteTarget {
    RemoteTarget {
        host: "192.0.2.1".into(),
        port: 47821,
        fingerprint: "fp".into(),
        device_token: "token".into(),
        routes: vec![],
        last_good: None,
    }
}

fn remote(key: &str, display: &str, purpose: &str) -> RemoteWorkspace {
    RemoteWorkspace {
        key: key.into(),
        display: display.into(),
        purpose: purpose.into(),
    }
}

fn keys(s: &AppState) -> Vec<String> {
    s.workspaces.iter().map(|w| w.key.clone()).collect()
}

/// A phone `AppState` with no workspaces; `active_workspace` stays set so
/// nothing tries to reach a desktop.
fn phone(app: &mut TestApp) -> gpui::Entity<AppState> {
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, _| {
        s.workspaces.clear();
        s.phone_client.enabled = true;
        s.phone_client.target = Some(target());
    });
    state
}

#[test]
fn reconcile_follows_the_desktop_order_and_renames() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = phone(&mut app);
    app.update_entity(&state, |s, _| {
        s.active_workspace = Some("ws-b".into());
        s.reconcile_remote_workspaces(
            &target(),
            vec![
                remote("ws-tasks", "conversations", "conversation"),
                remote("ws-a", "A", "project"),
                remote("ws-b", "B", "project"),
            ],
        );
        assert_eq!(keys(s), ["ws-tasks", "ws-a", "ws-b"]);
        assert_eq!(s.workspaces[0].display, "Tasks");
        assert_eq!(s.workspaces[0].purpose, WorkspacePurpose::Conversation);
        s.workspaces[2].status = "connected".into();

        s.reconcile_remote_workspaces(
            &target(),
            vec![
                remote("ws-tasks", "conversations", "conversation"),
                remote("ws-b", "B", "project"),
                remote("ws-a", "A renamed", "project"),
            ],
        );
        assert_eq!(keys(s), ["ws-tasks", "ws-b", "ws-a"]);
        assert_eq!(s.ws("ws-a").unwrap().display, "A renamed");
        assert_eq!(
            s.ws("ws-b").unwrap().status,
            "connected",
            "an existing handle is kept, not rebuilt"
        );
    });
}

#[test]
fn reconcile_drops_vanished_workspaces_without_touching_desktop_prefs() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = phone(&mut app);
    app.update_entity(&state, |s, _| {
        s.active_workspace = Some("ws-b".into());
        let list = vec![
            remote("ws-a", "A", "project"),
            remote("ws-b", "B", "project"),
        ];
        s.reconcile_remote_workspaces(&target(), list);
        s.session_drafts.insert("draft:ws-a".into(), "   ".into());
        s.phone_client.warmed.insert("ws-a".into());

        // Reconcile takes no `Context`, so it cannot enqueue a PreferenceChange.
        s.reconcile_remote_workspaces(&target(), vec![remote("ws-b", "B", "project")]);
        assert_eq!(keys(s), ["ws-b"]);
        assert!(!s.session_drafts.contains_key("draft:ws-a"));
        assert!(!s.phone_client.warmed.contains("ws-a"));
    });
}

#[test]
fn reconcile_keeps_the_active_workspace_and_unsent_drafts() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = phone(&mut app);
    app.update_entity(&state, |s, _| {
        s.active_workspace = Some("ws-a".into());
        let list = vec![
            remote("ws-a", "A", "project"),
            remote("ws-b", "B", "project"),
            remote("ws-c", "C", "project"),
        ];
        s.reconcile_remote_workspaces(&target(), list);
        s.session_drafts
            .insert("draft:ws-b".into(), "half a prompt".into());

        s.reconcile_remote_workspaces(&target(), vec![remote("ws-c", "C", "project")]);
        assert_eq!(
            keys(s),
            ["ws-c", "ws-a", "ws-b"],
            "kept workspaces follow the desktop's list"
        );

        // Once the user leaves it and the draft is sent, the next list drops it.
        s.active_workspace = Some("ws-c".into());
        s.session_drafts.remove("draft:ws-b");
        s.reconcile_remote_workspaces(&target(), vec![remote("ws-c", "C", "project")]);
        assert_eq!(keys(s), ["ws-c"]);
    });
}

#[test]
fn refresh_is_skipped_while_unpaired_busy_or_waiting_for_a_new_link() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = phone(&mut app);
    app.update_entity(&state, |s, _| {
        let now = Instant::now();
        assert!(!s.workspace_refresh_due(now), "no list applied yet");
        s.phone_client.next_refresh = Some(now + Duration::from_secs(5));
        assert!(!s.workspace_refresh_due(now), "not due yet");
        s.phone_client.next_refresh = Some(now);
        assert!(s.workspace_refresh_due(now));

        s.phone_client.list_in_flight = true;
        assert!(!s.workspace_refresh_due(now), "a fetch is running");
        s.phone_client.list_in_flight = false;

        s.phone_client.repair_required = true;
        assert!(!s.workspace_refresh_due(now), "repair_required");
        s.phone_client.repair_required = false;

        s.phone_client.target = None;
        assert!(!s.workspace_refresh_due(now), "unpaired");
    });
}

#[test]
fn phone_warms_the_desktop_selection_once_per_pairing() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = phone(&mut app);
    app.update_entity(&state, |s, _| {
        s.active_workspace = Some("ws-active".into());
        let list = vec![
            remote("ws-tasks", "", "conversation"),
            remote("ws-active", "Active", "project"),
            remote("ws-open", "Open", "project"),
            remote("ws-closed", "Closed", "project"),
        ];
        s.reconcile_remote_workspaces(&target(), list);
        s.sidebar_cache.set_open_folders(&HashSet::from([
            "ws-open".to_string(),
            "ws-active".to_string(),
        ]));
        let desktop = s.warm_targets();
        assert_eq!(desktop, ["ws-tasks", "ws-open"]);
        assert_eq!(s.remote_warm_targets(), desktop);
        assert!(
            s.remote_warm_targets().is_empty(),
            "a later refresh doesn't warm (and keep alive) them again"
        );
    });
}
