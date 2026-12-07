use crate::app::settings::SettingsSection;
use crate::app::{root::RootView, store::AppState, test_support::*};
use crate::provider_settings::antigravity::tests::sample_view;
use crate::provider_settings::antigravity::{AntigravityView, Confirm, SignIn};
use crate::shared::preferences::Preferences;
use crate::shared::settings::AppSettings;
use gpui::{MouseButton, Pixels, Point, TestApp, px, size};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::mpsc::Receiver;

fn app(path: std::path::PathBuf) -> TestApp {
    let mut app = TestApp::with_text_system_and_assets(
        Arc::new(gpui::NoopTextSystem::new()),
        Arc::new(ely_gpui_component::Assets),
    );
    app.update(|cx| {
        ely_gpui_component::init(cx);
        cx.set_global(TestTargets::default());
        Preferences::install_at(AppSettings::default(), path, Arc::new(|| false), cx);
    });
    app
}

fn target(app: &mut TestApp, id: &str) -> Point<Pixels> {
    app.read(|cx| {
        cx.global::<TestTargets>()
            .0
            .get(id)
            .unwrap_or_else(|| panic!("target {id} not rendered"))
            .center()
    })
}

fn sent(rx: &Receiver<String>) -> Vec<Value> {
    rx.try_iter()
        .map(|line| serde_json::from_str(&line).unwrap())
        .collect()
}

#[test]
fn antigravity_pane_reads_warns_before_google_sign_out_and_finishes_sign_in() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("gpui-antigravity-ui-{}", uuid::Uuid::now_v7()));
    let mut app = app(dir.join("setting.json"));
    let state = app.new_entity(AppState::for_test);
    let (tx, rx) = std::sync::mpsc::channel();
    let key = app.update_entity(&state, |s, _| {
        s.workspaces[0].inbound = Some(tx);
        s.workspaces[0].started = true;
        s.active_workspace = Some(s.workspaces[0].key.clone());
        s.provider_settings.view = crate::provider_settings::ProviderView::from_value(
            &crate::provider_settings::tests::sample_view(),
        );
        s.workspaces[0].key.clone()
    });
    let mut window = app.open_window(|_, cx| RootView::new(state.clone(), cx));
    window.simulate_resize(size(px(1280.), px(900.)));
    window
        .update(|view, window, cx| view.open_settings_section(SettingsSection::Models, window, cx));
    app.update_entity(&state, |s, _| s.provider_settings.loading = false);
    let _ = sent(&rx);
    window.draw();

    let nav = target(&mut app, "provider-nav-antigravity");
    window.simulate_click(nav, MouseButton::Left);
    let read = sent(&rx);
    assert_eq!(read.len(), 1);
    assert_eq!(read[0]["method"], "antigravity/read");
    app.update_entity(&state, |s, cx| {
        let id = read[0]["id"].as_u64().unwrap();
        s.handle_response(&key, id, Some(json!({ "view": sample_view() })), None, cx);
        assert!(s.provider_settings.antigravity_selected());
    });
    window.draw();
    target(&mut app, "antigravity-add");
    target(&mut app, "antigravity-signout-acc_k");
    // 只有用户点「使用」才换账号；当前账号没有该按钮。
    app.read(|cx| {
        assert!(
            !cx.global::<TestTargets>()
                .0
                .contains_key("antigravity-use-acc_k")
        )
    });
    let use_platform = target(&mut app, "antigravity-use-acc_p");
    window.simulate_click(use_platform, MouseButton::Left);
    let picked = sent(&rx);
    assert_eq!(picked[0]["method"], "antigravity/mutate");
    assert_eq!(
        picked[0]["params"],
        json!({ "operation": { "type": "setActiveAccount", "accountId": "acc_p" } })
    );
    app.update_entity(&state, |s, cx| {
        let id = picked[0]["id"].as_u64().unwrap();
        s.handle_response(&key, id, Some(json!({ "view": sample_view() })), None, cx);
    });
    window.draw();
    target(&mut app, "antigravity-signin-acc_p");

    // Google sign-out is confirmed inline with the shared-login warning.
    let mut signed_in = sample_view();
    signed_in["accounts"][0]["status"] = json!("signed-in");
    app.update_entity(&state, |s, _| {
        let view = AntigravityView::from_value(&signed_in).unwrap();
        s.provider_settings.antigravity.apply_view(view);
    });
    window.draw();
    let sign_out = target(&mut app, "antigravity-signout-acc_g");
    window.simulate_click(sign_out, MouseButton::Left);
    assert!(sent(&rx).is_empty(), "first click only asks");
    app.read(|cx| {
        let page = &state.read(cx).provider_settings.antigravity;
        assert_eq!(page.confirm, Some(Confirm::SignOut("acc_g".into())));
        let account = page.view.as_ref().unwrap().account("acc_g").unwrap();
        let warning = super::confirm_text(page.confirm.as_ref().unwrap(), account);
        assert!(warning.contains("terminal"));
    });
    window.draw();
    let confirm = target(&mut app, "antigravity-confirm");
    window.simulate_click(confirm, MouseButton::Left);
    let ops = sent(&rx);
    assert_eq!(ops[0]["method"], "antigravity/signOut");
    assert_eq!(ops[0]["params"], json!({ "accountId": "acc_g" }));
    app.update_entity(&state, |s, cx| {
        let id = ops[0]["id"].as_u64().unwrap();
        s.handle_response(&key, id, Some(json!({ "view": sample_view() })), None, cx);
        assert!(s.provider_settings.antigravity.confirm.is_none());
        // The agent answered sign-in with a link.
        s.provider_settings.antigravity.sign_in = Some(SignIn {
            account: "acc_g".into(),
            flow: Some("flow_9".into()),
            url: Some("https://accounts.google.com/o/oauth2/v2/auth?state=x".into()),
        });
    });
    window.draw();
    target(&mut app, "antigravity-signin-open");
    target(&mut app, "antigravity-signin-copy");
    let callback = target(&mut app, "antigravity-signin-callback");
    window.simulate_click(callback, MouseButton::Left);
    window.simulate_input("http://127.0.0.1:4242/oauth2callback?code=c");
    window.draw();
    let finish = target(&mut app, "antigravity-signin-finish");
    window.simulate_click(finish, MouseButton::Left);
    let done = sent(&rx);
    assert_eq!(done[0]["method"], "antigravity/signIn/complete");
    assert_eq!(
        done[0]["params"],
        json!({ "flowId": "flow_9", "callbackUrl": "http://127.0.0.1:4242/oauth2callback?code=c" })
    );
    assert!(!dir.exists());
}
