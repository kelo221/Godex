use super::*;
use crate::app::storage_maintenance::pump_job;
use crate::app::storage_maintenance::tests::{compaction_job, with_state};
use crate::app::storage_maintenance_process::JobEvent;
use crate::app::storage_process_identity::{child_creation, tests::blocking_child};
use crate::app::test_support::RUNTIME_TEST_LOCK;
use crate::backend::workspace::Pending;
use gpui::TestApp;

fn external(pid: u32) -> Option<ExternalCompaction> {
    Some(ExternalCompaction {
        pid,
        creation: None,
        started_at: now_ms(),
    })
}

fn temp_marker(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gpui-compaction-{name}-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(MARKER_FILE)
}

#[test]
fn compaction_waits_for_requests_and_starting_backends() {
    with_state(|s, _, _| {
        assert_eq!(s.compaction_blocker(), None);
        s.workspaces[0]
            .pending
            .insert(9, Pending::SubscribeConversation("task".into()));
        assert!(s.compaction_blocker().unwrap().contains("in flight"));
        s.workspaces[0].pending.clear();

        s.workspaces[1].pumping = true; // spawned, not ready
        assert!(s.compaction_blocker().unwrap().contains("starting"));
        s.workspaces[1].pumping = false;

        s.storage.external = external(1);
        assert!(s.compaction_blocker().unwrap().contains("already running"));
    });
}

#[test]
fn a_live_external_compaction_holds_every_spawn_until_it_ends() {
    with_state(|s, cx, _| {
        let key = s.workspaces[1].key.clone();
        s.storage.external = external(u32::MAX);
        s.spawn_workspace(&key, cx);
        assert!(!s.workspaces[1].pumping, "no backend starts while it runs");
        assert_eq!(s.storage.paused, vec![key.clone()]);
        s.start_retention(true, cx);
        assert!(s.storage.job.is_none(), "no retention while it runs");

        s.external_compaction_ended(cx);
        assert_eq!(s.storage.external, None);
        assert!(s.storage.paused.is_empty());
        // No launch candidates in tests: the replayed spawn reports it.
        assert_eq!(s.workspaces[1].status, "no backend");
    });
}

#[test]
fn the_marker_names_a_live_compaction_only() {
    let path = temp_marker("live");
    let mut child = blocking_child();
    let (pid, creation) = (child.id(), child_creation(&child));
    write_marker(Some(&path), pid, creation);
    assert_eq!(
        live_marker(&path).map(|m| (m.pid, m.creation)),
        Some((pid, creation))
    );

    // Dead (invalid) pid: the marker is deleted.
    std::fs::write(&path, r#"{"pid":0,"startedAt":1}"#).unwrap();
    assert_eq!(live_marker(&path), None);
    assert!(!path.exists());

    // This GPUI's own pid (reused after a reboot) never holds the backends.
    write_marker(Some(&path), std::process::id(), None);
    assert_eq!(live_marker(&path), None);
    assert!(!path.exists());

    // The pid runs but is another process (creation time differs): reused, not ours.
    if let Some(creation) = creation {
        write_marker(Some(&path), pid, Some(creation + 1));
        assert_eq!(live_marker(&path), None);
    }

    // Too old to trust even though the process matches.
    let old = format!(r#"{{"pid":{pid},"startedAt":1}}"#);
    std::fs::write(&path, old).unwrap();
    assert_eq!(live_marker(&path), None);
    assert_eq!(live_marker(&path.with_extension("missing")), None);
    child.kill().unwrap();
    child.wait().unwrap();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn waiting_on_an_external_compaction_stops_at_the_max_age() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut child = blocking_child();
    let live = ExternalCompaction {
        pid: child.id(),
        creation: child_creation(&child),
        started_at: now_ms(),
    };
    let max_age = MARKER_MAX_AGE.as_millis() as u64;
    assert!(live.still_running(now_ms()));
    // The same live process stops counting once the marker outlives the max age, also while
    // GPUI is already waiting on it (the poll loop re-checks the age every time).
    assert!(!live.still_running(live.started_at + max_age));
    // A marker dated in the future would never age out; more than 60 s ahead is rejected.
    let ahead = |secs: u64| ExternalCompaction {
        started_at: now_ms() + secs * 1000,
        ..live
    };
    assert!(ahead(30).still_running(now_ms()));
    assert!(!ahead(3600).still_running(now_ms()));
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, cx| {
        s.storage.external = Some(ExternalCompaction {
            started_at: now_ms() - max_age - 1,
            ..live
        });
        s.watch_external_compaction(cx);
    });
    app.run_until_parked();
    app.read(|cx| assert_eq!(state.read(cx).storage.external, None));
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn the_compaction_marker_is_removed_when_the_job_finishes() {
    with_state(|s, cx, _| {
        let path = temp_marker("job");
        s.storage.marker = Some(path.clone());
        s.storage.job = compaction_job();
        // The spawning thread wrote it (`storage_maintenance_process::run`); the UI thread
        // only removes it.
        write_marker(Some(&path), 42, Some(5));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(r#""creation":5"#), "{text}");
        s.handle_storage_event(7, JobEvent::Spawned(42), cx);
        assert!(path.exists());
        s.handle_storage_event(7, JobEvent::Finished(Ok(())), cx);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    });
}

#[test]
fn a_worker_that_ends_without_a_result_still_resumes_the_agents() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, cx| {
        let key = s.workspaces[0].key.clone();
        s.storage.job = compaction_job();
        s.storage.paused = vec![key];
        s.workspaces[0].status = PAUSED_STATUS.into();
        let (tx, rx) = futures::channel::mpsc::unbounded::<JobEvent>();
        tx.unbounded_send(JobEvent::Spawned(42)).unwrap();
        drop(tx); // the worker thread panicked before sending Finished
        cx.spawn(async move |this, cx| pump_job(this, cx, 7, rx).await)
            .detach();
    });
    app.run_until_parked();
    app.read(|cx| {
        let s = state.read(cx);
        assert!(!s.storage.compacting());
        assert!(s.storage.paused.is_empty());
        assert_ne!(s.workspaces[0].status, PAUSED_STATUS);
        assert!(
            s.storage
                .error
                .as_deref()
                .is_some_and(|e| e.contains("without reporting"))
        );
    });
}
