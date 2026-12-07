use super::*;
use serde_json::{Value, json};

pub(crate) fn sample_view() -> Value {
    json!({
        "revision": 3,
        "cli": { "status": "ready", "version": "1.5.9" },
        "activeAccountId": "acc_k",
        "accounts": [
            { "accountId": "acc_g", "label": "Me", "authMethod": "oauth-personal",
              "hasApiKey": false, "status": "signed-out" },
            { "accountId": "acc_k", "label": "Key", "authMethod": "gemini-api-key",
              "hasApiKey": true, "status": "signed-in" },
            { "accountId": "acc_p", "label": "Platform", "authMethod": "agent-platform",
              "gcpProject": "proj", "gcpLocation": "us-central1",
              "hasApiKey": false, "status": "error", "message": "boom" },
        ],
    })
}

fn view() -> AntigravityView {
    AntigravityView::from_value(&sample_view()).unwrap()
}

#[test]
fn parses_accounts_and_derives_nav_status() {
    let view = view();
    assert_eq!(view.revision, 3);
    assert_eq!(view.cli.version.as_deref(), Some("1.5.9"));
    assert_eq!(view.accounts.len(), 3);
    let platform = view.account("acc_p").unwrap();
    assert_eq!(platform.status, AccountStatus::Error);
    assert_eq!(platform.gcp_project, "proj");
    assert_eq!(platform.message.as_deref(), Some("boom"));
    assert_eq!(view.nav_status(), NavStatus::Ready);
    assert_eq!(view.active_account.as_deref(), Some("acc_k"));
    assert_eq!(view.google_holder(None).unwrap().id, "acc_g");
    assert!(view.google_holder(Some("acc_g")).is_none());
    assert_eq!(
        view.moved_order("acc_k", true).unwrap(),
        vec!["acc_k", "acc_g", "acc_p"]
    );
    assert!(view.moved_order("acc_g", true).is_none());

    let mut missing = sample_view();
    missing["cli"] = json!({ "status": "missing" });
    let missing = AntigravityView::from_value(&missing).unwrap();
    assert_eq!(missing.nav_status(), NavStatus::Attention);
    let mut empty = sample_view();
    empty["accounts"] = json!([]);
    let empty = AntigravityView::from_value(&empty).unwrap();
    assert_eq!(empty.nav_status(), NavStatus::Empty);
}

#[test]
fn callback_check_mirrors_the_protocol_schema() {
    assert!(valid_callback(
        "http://127.0.0.1:8085/oauth2callback?code=x"
    ));
    assert!(valid_callback("http://localhost:1/"));
    assert!(!valid_callback("http://127.0.0.1/"));
    assert!(!valid_callback("https://127.0.0.1:80/"));
    assert!(!valid_callback("http://evil.example:80/"));
    assert!(!valid_callback("http://127.0.0.1:80"));
}

#[test]
fn applying_a_view_settles_finished_sign_in_and_drops_stale_ui() {
    let mut state = AntigravityState {
        sign_in: Some(SignIn {
            account: "acc_g".into(),
            flow: None,
            url: None,
        }),
        editing: Some(Editing {
            account: Some("gone".into()),
        }),
        confirm: Some(Confirm::Remove("gone".into())),
        ..Default::default()
    };
    // start 还没应答：旧 view 不能关闭面板。
    state.apply_view(view());
    assert!(state.sign_in.is_some());
    assert!(state.editing.is_none());
    assert!(state.confirm.is_none());

    state.sign_in.as_mut().unwrap().flow = Some("flow_1".into());
    let mut signing = sample_view();
    signing["accounts"][0]["status"] = json!("signing-in");
    state.apply_view(AntigravityView::from_value(&signing).unwrap());
    assert!(state.sign_in.is_some(), "still signing in");
    let mut done = sample_view();
    done["accounts"][0]["status"] = json!("signed-in");
    state.apply_view(AntigravityView::from_value(&done).unwrap());
    assert!(state.sign_in.is_none());
}
