use super::*;
use crate::app::settings::SettingsSection;
use crate::app::store::AppState;
use crate::app::test_support::{RUNTIME_TEST_LOCK, TestTargets};
use crate::shared::preferences::Preferences;
use gpui::{MouseButton, TestApp, size};
use std::sync::Arc;

fn report() -> Vec<Entry> {
    [
        (Some("A"), Status::Imported),
        (Some("B"), Status::Missing),
        (Some("A"), Status::Updated),
        (None, Status::Missing),
        (Some("A"), Status::Conflict),
    ]
    .into_iter()
    .map(|(project, status)| Entry {
        project: project.map(str::to_owned),
        title: "Test note".into(),
        status,
        source: "Source text".into(),
        local: (status != Status::Missing).then(|| "Local text".into()),
        ..Default::default()
    })
    .collect()
}

#[test]
fn filtering_keeps_original_report_indices_and_separates_unscoped_notes() {
    let report = report();
    let all = Comparison::new(&report, None);
    assert_eq!(all.counts, [1, 2, 1, 1]);
    assert_eq!(all.review, [1, 2, 3, 4]);
    let project = Comparison::new(&report, Some("A"));
    assert_eq!(project.counts, [1, 0, 1, 1]);
    assert_eq!(project.review, [2, 4]);
    assert_eq!(Comparison::new(&report, Some("")).review, [3]);
    assert!(Comparison::new(&report, Some("gone")).review.is_empty());
}

#[test]
fn reviewing_a_filtered_report_never_offers_to_apply_an_unrelated_note() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let temp = tempfile::tempdir().unwrap();
    let mut app = TestApp::with_text_system_and_assets(
        Arc::new(gpui::NoopTextSystem::new()),
        Arc::new(ely_gpui_component::Assets),
    );
    app.update(|cx| {
        ely_gpui_component::init(cx);
        cx.set_global(TestTargets::default());
        Preferences::install_at(
            Default::default(),
            temp.path().join("setting.json"),
            Arc::new(|| false),
            cx,
        );
    });
    let state = app.new_entity(AppState::for_test);
    let mut window = app.open_window(|_, cx| RootView::new(state.clone(), cx));
    window.simulate_resize(size(px(1280.), px(1200.)));
    window.update(|view, window, cx| {
        window.bounds_changed(cx);
        view.open_settings_section(SettingsSection::Memory, window, cx);
        view.settings.parity.report = Some(report());
        view.settings.parity.project = Some("A".into());
    });
    window.draw();
    let review = app.read(|cx| cx.global::<TestTargets>().0["memory-review"].center());
    window.simulate_click(review, MouseButton::Left);
    window.read(|view, _| assert!(view.settings.parity.reviewing));
    for (index, allowed) in [(4, true), (1, false), (0, false), (usize::MAX, false)] {
        app.update(|cx| cx.global_mut::<TestTargets>().0.clear());
        window.update(|view, _, cx| {
            view.settings.parity.selected = Some(index);
            cx.notify();
        });
        window.draw();
        app.read(|cx| {
            let targets = &cx.global::<TestTargets>().0;
            assert!(targets.contains_key("memory-note"));
            assert_eq!(targets.contains_key("memory-apply"), allowed);
        });
    }
}
