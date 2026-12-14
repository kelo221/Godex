use super::*;
use crate::app::store::AppState;
use crate::app::test_support::{RUNTIME_TEST_LOCK, TestTargets};
use crate::shared::preferences::Preferences;
use crate::shared::settings::load_settings_from_path;
use gpui::{MouseButton, TestApp, px, size};
use std::sync::Arc;

#[test]
fn preview_is_idle_on_open_and_closing_cancels_the_worker() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("setting.json");
    let mut app = TestApp::with_text_system_and_assets(
        Arc::new(gpui::NoopTextSystem::new()),
        Arc::new(ely_gpui_component::Assets),
    );
    app.update(|cx| {
        ely_gpui_component::init(cx);
        cx.set_global(TestTargets::default());
        Preferences::install_at(load_settings_from_path(&path), path, Arc::new(|| false), cx);
    });
    let state = app.new_entity(AppState::for_test);
    let mut window = app.open_window(|_, cx| RootView::new(state.clone(), cx));
    window.simulate_resize(size(px(1280.), px(820.)));
    window.update(|_, window, cx| window.bounds_changed(cx));
    window.draw();
    let gear = app.read(|cx| cx.global::<TestTargets>().0["open-settings"].center());
    window.simulate_click(gear, MouseButton::Left);
    window.draw();
    assert!(app.read(|cx| cx.global::<TestTargets>().0.contains_key("godex-check")));
    let mut cancelled = window.update(|view, _, _| {
        assert!(matches!(view.settings.godex, Preview::Idle));
        view.settings.godex.begin(Action::Check).unwrap().1
    });
    window.simulate_keystroke("escape");
    assert!(cancelled.try_recv().is_err());
    window.update(|view, window, cx| {
        view.open_settings(window, cx);
        view.settings.godex = Preview::Ready(Summary::SignedIn {
            plan: "test".into(),
            models: Some(2),
            limits: Some(RateLimits {
                primary: Some(godex_codex_bridge::RateLimitWindow {
                    used_percent: 3,
                    window_duration_mins: Some(10080),
                    resets_at: Some(4_102_444_800),
                }),
                secondary: None,
            }),
        });
    });
    window.draw();
    window.simulate_keystroke("escape");
    window.draw();
    window.update(|view, _, _| {
        assert!(!view.settings.open);
        let weekly = view.settings.godex.limits().unwrap().weekly().unwrap();
        assert_eq!(weekly.remaining_percent(), 97);
    });
    app.read(|cx| {
        let targets = &cx.global::<TestTargets>().0;
        assert!(targets["godex-usage"].center().y < targets["open-settings"].center().y);
    });
}

#[test]
fn only_a_current_explicit_login_can_open_the_browser() {
    let mut preview = Preview::default();
    assert!(preview.begin(Action::Login).is_none());
    let (check, _rx) = preview.begin(Action::Check).unwrap();
    assert!(preview.begin(Action::Check).is_none());
    preview.apply(check, Event::Browser("stale".into()), |_| panic!());
    preview.apply(check, Event::Done(Some(Summary::SignedOut)), |_| panic!());
    let (login, mut cancel) = preview.begin(Action::Login).unwrap();
    let mut opened = false;
    preview.apply(login, Event::Browser("test".into()), |_| opened = true);
    assert!(opened);
    preview = Preview::Idle;
    assert!(cancel.try_recv().is_err());
    let (next, _rx) = preview.begin(Action::Check).unwrap();
    preview.apply(login, Event::Browser("stale".into()), |_| panic!());
    preview.apply(login, Event::Done(None), |_| panic!());
    assert!(matches!(preview, Preview::Pending { id, .. } if id == next));
    let signed_in = Summary::SignedIn {
        plan: "test".into(),
        models: None,
        limits: None,
    };
    preview.apply(next, Event::Done(Some(signed_in)), |_| panic!());
    assert!(preview.limits().is_none());
    assert_eq!(preview.usage_rows().len(), 1);
    assert!(preview.begin(Action::Logout).is_some());
}

#[test]
fn signed_in_usage_survives_missing_models_and_clears_on_logout() {
    let limits = RateLimits {
        secondary: Some(godex_codex_bridge::RateLimitWindow {
            used_percent: 32,
            window_duration_mins: Some(10080),
            resets_at: Some(4_102_444_800),
        }),
        ..Default::default()
    };
    let mut preview = Preview::Ready(Summary::SignedIn {
        plan: "test".into(),
        models: None,
        limits: Some(limits),
    });
    assert_eq!(preview.limits(), Some(&limits));
    assert!(preview.usage_rows().iter().any(|row| row.contains("68%")));
    let (id, _rx) = preview.begin(Action::Logout).unwrap();
    preview.apply(id, Event::Done(Some(Summary::SignedOut)), |_| panic!());
    assert!(preview.limits().is_none());
    assert!(preview.usage_rows().is_empty());
}
