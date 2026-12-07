use super::*;
use crate::app::test_support::RUNTIME_TEST_LOCK;
use crate::backend::launcher::BackendLaunch;
use crate::backend::workspace::{Pending, WorkspaceHandle};
use crate::conversation::model::{ConversationState, SessionEntry};
use gpui::TestApp;
use serde_json::json;

pub(crate) fn entry(sid: &str, phase: &str) -> SessionEntry {
    SessionEntry {
        session_id: sid.into(),
        title: sid.into(),
        phase: phase.into(),
        last_activity_at: None,
        sort_activity_at: None,
        preview: String::new(),
        has_background_work: false,
    }
}

/// Two local workspaces; the first is started with a live inbound channel.
pub(crate) fn with_state<R>(
    run: impl FnOnce(&mut AppState, &mut Context<AppState>, &std::sync::mpsc::Receiver<String>) -> R,
) -> R {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    let (tx, rx) = std::sync::mpsc::channel();
    app.update_entity(&state, |s, cx| {
        s.workspaces.push(WorkspaceHandle::new(
            std::env::temp_dir().join("zcode-gpui-storage-second"),
            vec![],
        ));
        let ws = &mut s.workspaces[0];
        ws.inbound = Some(tx);
        ws.started = true;
        run(s, cx, &rx)
    })
}

pub(crate) fn compaction_job() -> Option<StorageJob> {
    Some(StorageJob {
        id: 7,
        kind: StorageJobKind::Compaction,
        progress: None,
    })
}

#[test]
fn purged_tasks_leave_lists_conversations_cache_and_backend_indexes() {
    with_state(|s, cx, rx| {
        s.workspaces[0].sessions = vec![entry("old", "idle"), entry("kept", "idle")];
        s.session_drafts.insert("old".into(), "draft".into());
        s.session_drafts.insert("kept".into(), "draft".into());
        s.draft_submission_overrides
            .insert("old".into(), json!({"mode": "edit"}));
        s.recovered_attachments.insert("old".into(), Vec::new());
        s.workspaces[1].sessions = vec![entry("old_other", "idle")];
        s.conversations
            .insert("old".into(), ConversationState::default());
        s.conversations
            .insert("kept".into(), ConversationState::default());
        s.child_owner.insert(
            "old_child".into(),
            (s.workspaces[0].key.clone(), "old".into()),
        );
        s.active = Some("old".into());
        let key = s.workspaces[0].key.clone();
        s.sidebar_cache
            .record(&key, &[entry("old", "idle"), entry("kept", "idle")]);

        s.apply_retention_report(&["old".into(), "old_other".into()], cx);
        assert!(!s.session_drafts.contains_key("old"));
        assert!(s.session_drafts.contains_key("kept"));
        assert!(s.draft_submission_overrides.is_empty());
        assert!(s.recovered_attachments.is_empty());

        let listed: Vec<_> = s.workspaces[0]
            .sessions
            .iter()
            .map(|e| e.session_id.as_str())
            .collect();
        assert_eq!(listed, ["kept"]);
        assert!(s.workspaces[1].sessions.is_empty());
        assert!(!s.conversations.contains_key("old"));
        assert!(s.conversations.contains_key("kept"));
        assert!(s.child_owner.is_empty());
        assert_eq!(s.active, None);
        let cached: Vec<_> = s
            .sidebar_cache
            .rows(&key)
            .into_iter()
            .map(|e| e.session_id)
            .collect();
        assert_eq!(cached, ["kept"]);
        // Only the started backend is told to forget; the other one has no index yet.
        let line = rx.try_recv().expect("forget request sent");
        let request: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["method"], "v4/storage/sessionData/forget");
        assert_eq!(request["params"]["sessionIds"], json!(["old", "old_other"]));
        assert!(rx.try_recv().is_err());
        assert!(
            s.workspaces[0]
                .pending
                .values()
                .any(|p| matches!(p, Pending::RawQuery(_)))
        );
    });
}

#[test]
fn an_empty_report_changes_nothing() {
    with_state(|s, cx, rx| {
        s.workspaces[0].sessions = vec![entry("kept", "idle")];
        s.apply_retention_report(&[], cx);
        assert_eq!(s.workspaces[0].sessions.len(), 1);
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn spawns_are_deferred_while_compacting_and_replayed_after() {
    with_state(|s, cx, _| {
        let key = s.workspaces[1].key.clone();
        s.storage.job = compaction_job();
        s.spawn_workspace(&key, cx);
        assert!(
            !s.workspaces[1].pumping,
            "no backend may start during VACUUM"
        );
        assert_eq!(s.storage.paused, vec![key.clone()]);
        s.spawn_workspace(&key, cx);
        assert_eq!(s.storage.paused.len(), 1, "a key is deferred once");

        s.handle_storage_event(7, JobEvent::Finished(Ok(())), cx);
        assert!(s.storage.job.is_none());
        assert!(s.storage.paused.is_empty());
        // The test state has no launch candidates, so the replayed spawn reports it.
        assert_eq!(s.workspaces[1].status, "no backend");
    });
}

#[test]
fn compaction_is_refused_while_an_agent_is_busy() {
    with_state(|s, cx, _| {
        s.workspaces[0].sessions = vec![entry("live", "running")];
        assert!(s.compaction_blocker().is_some());
        s.start_compaction(cx);
        assert!(s.storage.job.is_none());
        assert!(s.storage.error.is_some());
        assert!(s.workspaces[0].started, "busy agents are never unloaded");
    });
}

#[test]
fn compaction_pauses_every_started_backend_first() {
    with_state(|s, cx, _| {
        s.launch_candidates = vec![BackendLaunch {
            program: "zcode-gpui-test-no-such-program".into(),
            args: vec!["app-server".into()],
            envs: vec![],
            describe: "test".into(),
        }];
        s.workspaces[0].sessions = vec![entry("done", "idle")];
        let key = s.workspaces[0].key.clone();
        s.start_compaction(cx);
        assert!(s.storage.compacting());
        assert!(!s.workspaces[0].started);
        assert!(s.workspaces[0].inbound.is_none());
        assert_eq!(s.workspaces[0].status, PAUSED_STATUS);
        assert_eq!(s.storage.paused, vec![key]);
        assert!(s.compaction_blocker().is_some(), "one job at a time");
    });
}

#[test]
fn reports_progress_and_results_only_for_the_owned_job() {
    with_state(|s, cx, _| {
        s.workspaces[0].sessions = vec![entry("old", "idle")];
        s.storage.job = Some(StorageJob {
            id: 3,
            kind: StorageJobKind::Retention,
            progress: None,
        });
        s.handle_storage_event(
            3,
            JobEvent::Line(json!({"kind": "progress", "done": 20, "total": 45})),
            cx,
        );
        assert_eq!(s.storage.job.as_ref().unwrap().progress, Some((20, 45)));

        // A stale job's report is ignored.
        s.handle_storage_event(
            2,
            JobEvent::Line(
                json!({"kind": "retention", "status": "completed", "deletedTaskIds": ["old"]}),
            ),
            cx,
        );
        assert_eq!(s.workspaces[0].sessions.len(), 1);

        s.handle_storage_event(
            3,
            JobEvent::Line(json!({
                "kind": "retention", "status": "completed", "deletedTaskIds": ["old"],
                "deletedTasks": 1, "deletedSubagents": 4, "deletedSessions": 5,
                "failed": [], "fileBytes": 2048, "reclaimableBytes": 4096, "extra": true
            })),
            cx,
        );
        assert!(s.workspaces[0].sessions.is_empty());
        let report = s.storage.last_retention.clone().unwrap();
        assert_eq!(report.deleted_subagents, 4);
        assert_eq!(report.file_bytes, 2048);

        s.handle_storage_event(3, JobEvent::Finished(Err("boom".into())), cx);
        assert!(s.storage.job.is_none());
        assert!(s.storage.error.is_some());
    });
}

#[test]
fn parses_stats_and_compaction_reports() {
    with_state(|s, cx, _| {
        s.storage.job = Some(StorageJob {
            id: 1,
            kind: StorageJobKind::Stats,
            progress: None,
        });
        s.handle_storage_line(
            json!({
                "kind": "stats", "dbPath": "x", "dbBytes": 10, "walBytes": 1, "pageSize": 4096,
                "liveBytes": 8, "reclaimableBytes": 2, "diskFreeBytes": 99
            }),
            cx,
        );
        assert_eq!(
            s.storage.stats,
            Some(StorageStats {
                db_bytes: 10,
                wal_bytes: 1,
                live_bytes: 8,
                reclaimable_bytes: 2,
                disk_free_bytes: 99
            })
        );
        s.handle_storage_line(
            json!({
                "kind": "compaction", "status": "insufficient-disk", "beforeBytes": 10,
                "afterBytes": 10, "requiredBytes": 100, "diskFreeBytes": 5, "durationMs": 1,
                "volume": "temp"
            }),
            cx,
        );
        let report = s.storage.last_compaction.clone().unwrap();
        assert_eq!(report.status, "insufficient-disk");
        assert_eq!(report.required_bytes, Some(100));
        assert_eq!(report.volume.as_deref(), Some("temp"));
    });
}

#[test]
fn retention_arguments_follow_the_saved_policy() {
    with_state(|s, cx, _| {
        // No launch candidate: the job cannot start and reports why, nothing else changes.
        s.start_retention(false, cx);
        assert!(s.storage.job.is_none());
        assert!(s.storage.error.is_some());
    });
    let policy = crate::shared::storage_retention_setting::RetentionPolicy::default();
    let launch = crate::app::storage_maintenance_process::first_launch(
        &[BackendLaunch {
            program: "zcode-backend".into(),
            args: vec!["app-server".into(), "--stdio".into()],
            envs: vec![],
            describe: "compiled".into(),
        }],
        &[
            vec!["retention".to_owned()],
            policy.cli_args(),
            vec![
                "--min-interval-hours".into(),
                AUTO_MIN_INTERVAL_HOURS.into(),
            ],
        ]
        .concat(),
    )
    .unwrap();
    assert_eq!(
        launch.args,
        [
            "storage-maintenance",
            "retention",
            "--subagent-days",
            "14",
            "--task-days",
            "90",
            "--min-interval-hours",
            "20"
        ]
    );
}

/// Saves `policy` to a temp settings file and runs the automatic retention start; returns
/// the CLI arguments it launched with.
fn auto_retention_args(
    policy: crate::shared::storage_retention_setting::RetentionPolicy,
) -> Vec<String> {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("gpui-retention-args-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("setting.json");
    let mut app = TestApp::with_text_system_and_assets(
        std::sync::Arc::new(gpui::NoopTextSystem::new()),
        std::sync::Arc::new(ely_gpui_component::Assets),
    );
    app.update(|cx| {
        ely_gpui_component::init(cx);
        let mut settings = crate::shared::settings::load_settings_from_path(&path);
        settings.set_storage_retention(policy);
        crate::shared::preferences::Preferences::install_at(
            settings,
            path.clone(),
            std::sync::Arc::new(|| false),
            cx,
        );
    });
    let state = app.new_entity(AppState::for_test);
    let args = app.update_entity(&state, |s, cx| {
        s.launch_candidates = vec![BackendLaunch {
            program: "zcode-gpui-test-no-such-program".into(),
            args: vec!["app-server".into()],
            envs: vec![],
            describe: "test".into(),
        }];
        s.start_retention(false, cx);
        assert_eq!(
            s.storage.job.as_ref().map(|job| job.kind),
            Some(StorageJobKind::Retention)
        );
        s.storage.last_args.clone()
    });
    let _ = std::fs::remove_dir_all(dir);
    args
}

#[test]
fn auto_retention_still_runs_with_both_rules_off_to_finish_interrupted_trees() {
    use crate::shared::storage_retention_setting::{RetentionDays, RetentionPolicy};
    assert_eq!(
        auto_retention_args(RetentionPolicy {
            subagent: RetentionDays::Off,
            task: RetentionDays::Off,
        }),
        [
            "retention",
            "--subagent-days",
            "off",
            "--task-days",
            "off",
            "--min-interval-hours",
            "20"
        ]
    );
}

#[test]
fn start_retention_passes_the_saved_non_default_policy() {
    use crate::shared::storage_retention_setting::{RetentionDays, RetentionPolicy};
    assert_eq!(
        auto_retention_args(RetentionPolicy {
            subagent: RetentionDays::Days(7),
            task: RetentionDays::Off,
        }),
        [
            "retention",
            "--subagent-days",
            "7",
            "--task-days",
            "off",
            "--min-interval-hours",
            "20"
        ]
    );
}
