use super::*;
use crate::app::store::AppState;
use crate::app::test_support::{RUNTIME_TEST_LOCK, TestTargets};
use crate::shared::preferences::Preferences;
use crate::shared::settings::load_settings_from_path;
use gpui::{MouseButton, TestApp, px, size};
use std::sync::Arc;

fn test_app(dir: &tempfile::TempDir) -> TestApp {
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
    app
}

#[test]
fn native_settings_use_shared_model_and_effort_without_reading_provider_settings() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut app = test_app(&dir);
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, _| {
        s.native.test_catalog();
        s.provider_settings.error = Some("untouched".into());
    });
    let mut window = app.open_window(|window, cx| {
        let mut view = RootView::new(state.clone(), cx);
        view.open_settings_section(crate::app::settings::SettingsSection::Models, window, cx);
        view
    });
    window.simulate_resize(size(px(1280.), px(820.)));
    window.update(|_, window, cx| window.bounds_changed(cx));
    for (selector, key, effort) in [
        ("godex-model", "end", "medium"),
        ("godex-effort", "home", "high"),
    ] {
        window.draw();
        let target = app.read(|cx| {
            let targets = &cx.global::<TestTargets>().0;
            assert!(!targets.contains_key("provider-add"));
            assert!(!targets.contains_key("provider-refresh"));
            assert!(targets.contains_key("godex-logout"));
            targets[selector].center()
        });
        window.simulate_click(target, MouseButton::Left);
        window.simulate_keystroke(key);
        window.simulate_keystroke("enter");
        app.read(|cx| {
            let s = state.read(cx);
            assert_eq!(s.native.selected(), Some(("beta", Some(effort))));
            assert_eq!(s.provider_settings.error.as_deref(), Some("untouched"));
        });
    }
}

#[test]
fn preview_is_idle_on_open_and_closing_cancels_the_worker() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let mut app = test_app(&dir);
    let state = app.new_entity(AppState::for_test);
    let mut window = app.open_window(|_, cx| RootView::new(state.clone(), cx));
    window.simulate_resize(size(px(1280.), px(820.)));
    window.update(|_, window, cx| window.bounds_changed(cx));
    window.draw();
    let gear = app.read(|cx| cx.global::<TestTargets>().0["open-settings"].center());
    window.simulate_click(gear, MouseButton::Left);
    window.draw();
    assert!(app.read(|cx| cx.global::<TestTargets>().0.contains_key("godex-check")));
    let mut cancelled = window.update(|view, _, cx| {
        view.state.update(cx, |s, _| {
            assert!(matches!(s.native.account, Preview::Idle));
            s.native.account.begin(Action::Check).unwrap().1
        })
    });
    window.simulate_keystroke("escape");
    assert!(cancelled.try_recv().is_err());
    window.update(|view, window, cx| {
        view.open_settings(window, cx);
        view.state.update(cx, |s, _| {
            s.native.account = Preview::Ready(Summary::SignedIn {
                plan: "test".into(),
                models: None,
                limits: Some(RateLimits {
                    primary: Some(godex_codex_bridge::RateLimitWindow {
                        used_percent: 3,
                        window_duration_mins: Some(10080),
                        resets_at: Some(4_102_444_800),
                    }),
                    secondary: None,
                }),
            })
        });
    });
    window.draw();
    window.simulate_keystroke("escape");
    window.draw();
    window.update(|view, _, cx| {
        assert!(!view.settings.open);
        let weekly = view
            .state
            .read(cx)
            .native
            .account
            .limits()
            .unwrap()
            .weekly()
            .unwrap();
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
    preview.close_settings(true);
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
fn native_refresh_survives_settings_close_and_stale_results_cannot_undo_logout() {
    use crate::app::native_models::NativeModels;
    let signed_in = || {
        let mut fixture = NativeModels::default();
        fixture.test_catalog();
        let Preview::Ready(summary) = fixture.account else {
            panic!()
        };
        Event::Done(Some(summary))
    };
    let mut native = NativeModels::default();
    native.test_catalog();
    native.select_model("beta");
    native.select_effort("high");
    let (refresh, mut cancel) = native.account.begin(Action::Check).unwrap();
    native.account.close_settings(true);
    assert_eq!(cancel.try_recv(), Ok(None));
    assert!(native.selected().is_none());
    assert_eq!(
        native.account.apply(refresh, signed_in(), |_| panic!()),
        Some(true)
    );
    assert_eq!(native.selected(), Some(("beta", Some("high"))));
    let (logout, _rx) = native.account.begin(Action::Logout).unwrap();
    assert!(native.models().is_empty());
    assert_eq!(
        native.account.apply(refresh, signed_in(), |_| panic!()),
        None
    );
    assert_eq!(
        native
            .account
            .apply(logout, Event::Done(Some(Summary::SignedOut)), |_| panic!()),
        Some(false)
    );
    assert_eq!(
        native.account.apply(refresh, signed_in(), |_| panic!()),
        None
    );
    assert!(native.signed_out());
    assert!(native.selected().is_none());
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
