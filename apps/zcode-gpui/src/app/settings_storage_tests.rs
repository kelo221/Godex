use crate::app::root::RootView;
use crate::app::settings::SettingsSection;
use crate::app::settings_storage::{compaction_status, format_storage_bytes, retention_status};
use crate::app::storage_maintenance::{
    CompactionReport, RetentionReport, StorageJob, StorageJobKind, StorageMaintenance,
};
use crate::app::store::AppState;
use crate::app::test_support::{RUNTIME_TEST_LOCK, TestTargets};
use crate::shared::preferences::Preferences;
use crate::shared::settings::load_settings_from_path;
use gpui::{MouseButton, TestApp, px, size};
use std::sync::Arc;

#[test]
fn sizes_read_in_the_largest_whole_unit() {
    assert_eq!(format_storage_bytes(512), "512 B");
    assert_eq!(format_storage_bytes(1536), "1.5 KB");
    assert_eq!(format_storage_bytes(12_562_779_750), "11.7 GB");
}

#[test]
fn status_lines_describe_progress_and_results() {
    let mut storage = StorageMaintenance::default();
    storage.job = Some(StorageJob {
        id: 1,
        kind: StorageJobKind::Retention,
        progress: Some((20, 45)),
    });
    assert!(retention_status(&storage).unwrap().ends_with("20/45"));
    storage.job = None;
    storage.last_retention = Some(RetentionReport {
        status: "skipped".into(),
        reason: Some("recent".into()),
        ..Default::default()
    });
    assert_eq!(
        retention_status(&storage).as_deref(),
        Some("Already cleaned up recently.")
    );
    storage.last_compaction = Some(CompactionReport {
        status: "compacted".into(),
        before_bytes: 12_562_779_750,
        after_bytes: 5 * 1024 * 1024 * 1024,
        ..Default::default()
    });
    assert_eq!(
        compaction_status(&storage).as_deref(),
        Some("Compacted: 11.7 GB → 5.0 GB")
    );
    storage.last_compaction = Some(CompactionReport {
        status: "busy".into(),
        ..Default::default()
    });
    assert!(
        compaction_status(&storage)
            .unwrap()
            .contains("Try again later")
    );
    storage.last_compaction = Some(CompactionReport {
        status: "incomplete".into(),
        ..Default::default()
    });
    assert!(
        compaction_status(&storage)
            .unwrap()
            .contains("releases the log")
    );
    storage.last_compaction = Some(CompactionReport {
        status: "insufficient-disk".into(),
        volume: Some("temp".into()),
        disk_free_bytes: Some(1024),
        required_bytes: Some(4096),
        ..Default::default()
    });
    assert_eq!(
        compaction_status(&storage).as_deref(),
        Some("Not enough free space in the temporary folder: 1.0 KB / 4.0 KB")
    );
    storage.last_retention = Some(RetentionReport {
        status: "failed".into(),
        reason: Some("lease-lost".into()),
        ..Default::default()
    });
    assert!(retention_status(&storage).unwrap().contains("took over"));
}

#[test]
fn the_storage_pane_renders_its_controls_and_forwards_clicks() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("gpui-storage-pane-{}", uuid::Uuid::now_v7()));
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
    let mut window = app.open_window(|_, cx| RootView::new(state.clone(), cx));
    window.simulate_resize(size(px(1280.), px(820.)));
    window.update(|_, window, cx| window.bounds_changed(cx));
    window.draw();
    let gear = app.read(|cx| cx.global::<TestTargets>().0["open-settings"].center());
    window.simulate_click(gear, MouseButton::Left);
    window.draw();
    let section = app.read(|cx| cx.global::<TestTargets>().0["settings-storage"].center());
    window.simulate_click(section, MouseButton::Left);
    window.read(|v, _| assert!(v.settings.section == SettingsSection::Storage));
    window.draw();
    let targets = app.read(|cx| cx.global::<TestTargets>().0.clone());
    for id in [
        "settings-storage-subagent-days",
        "settings-storage-task-days",
        "settings-storage-clean-now",
        "settings-storage-refresh",
        "settings-storage-compact",
    ] {
        assert!(targets.contains_key(id), "{id} rendered");
    }
    // Entering the section asked for stats; the test state has no backend to run them.
    app.read(|cx| {
        let storage = &state.read(cx).storage;
        assert!(storage.job.is_none());
        assert!(
            storage
                .error
                .as_deref()
                .is_some_and(|e| e.contains("No backend"))
        );
    });
    app.update_entity(&state, |s, _| s.storage.error = None);
    window.draw();
    let clean = app.read(|cx| cx.global::<TestTargets>().0["settings-storage-clean-now"].center());
    window.simulate_click(clean, MouseButton::Left);
    app.read(|cx| {
        assert!(
            state
                .read(cx)
                .storage
                .error
                .as_deref()
                .is_some_and(|e| e.contains("No backend"))
        );
    });
    // While a compaction from an earlier GPUI runs, "Clean up now" and "Refresh" do nothing.
    app.update_entity(&state, |s, _| {
        s.storage.error = None;
        s.storage.external = Some(crate::app::storage_compaction::ExternalCompaction {
            pid: u32::MAX,
            creation: None,
            started_at: 0,
        });
    });
    window.draw();
    for id in ["settings-storage-clean-now", "settings-storage-refresh"] {
        let at = app.read(|cx| cx.global::<TestTargets>().0[id].center());
        window.simulate_click(at, MouseButton::Left);
    }
    app.read(|cx| {
        let storage = &state.read(cx).storage;
        assert!(storage.job.is_none() && storage.error.is_none());
    });
    drop(window);
    std::fs::remove_dir_all(dir).unwrap();
}
