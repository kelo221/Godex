use crate::app::store::AppState;
use crate::provider_settings::antigravity::tests::sample_view;
use gpui::{AppContext, TestAppContext};
use serde_json::{Value, json};
use std::sync::mpsc::Receiver;

fn connect(s: &mut AppState) -> (String, Receiver<String>) {
    let key = s.workspaces[0].key.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    s.workspaces[0].inbound = Some(tx);
    s.workspaces[0].started = true;
    s.active_workspace = Some(key.clone());
    (key, rx)
}

fn next(rx: &Receiver<String>) -> Value {
    serde_json::from_str(&rx.try_recv().unwrap()).unwrap()
}

fn id(sent: &Value) -> u64 {
    sent["id"].as_u64().unwrap()
}

#[gpui::test]
fn read_mutate_and_old_agents(cx: &mut TestAppContext) {
    let state = cx.new(AppState::for_test);
    state.update(cx, |s, cx| {
        let (key, rx) = connect(s);
        s.read_antigravity(true, cx);
        let sent = next(&rx);
        assert_eq!(sent["method"], "antigravity/read");
        assert_eq!(sent["params"], json!({ "refresh": true }));
        s.handle_response(
            &key,
            id(&sent),
            Some(json!({ "view": sample_view() })),
            None,
            cx,
        );
        let page = &s.provider_settings.antigravity;
        assert!(!page.loading);
        assert_eq!(page.view.as_ref().unwrap().accounts.len(), 3);

        s.provider_settings.antigravity.editing =
            Some(crate::provider_settings::antigravity::Editing { account: None });
        s.mutate_antigravity(
            json!({ "type": "setActiveAccount", "accountId": "acc_p" }),
            cx,
        );
        let sent = next(&rx);
        assert_eq!(sent["method"], "antigravity/mutate");
        assert!(s.provider_settings.antigravity.busy);
        // 一次只发一个；忙时的第二个请求被拒绝（按钮本就禁用）。
        s.sign_out_antigravity("acc_k", cx);
        assert!(rx.try_recv().is_err());
        let rule = json!({ "code": -32030, "message": "already uses the Google login" });
        s.handle_response(&key, id(&sent), None, Some(rule), cx);
        let page = &s.provider_settings.antigravity;
        assert!(!page.busy);
        assert!(page.editing.is_some(), "a failed save keeps the form open");
        assert_eq!(page.error.as_deref(), Some("already uses the Google login"));

        s.provider_settings.antigravity = Default::default();
        s.read_antigravity(false, cx);
        let sent = next(&rx);
        let missing = json!({ "code": -32601, "message": "Method not found" });
        s.handle_response(&key, id(&sent), None, Some(missing), cx);
        assert!(s.provider_settings.antigravity.unavailable);
        assert!(s.provider_settings.antigravity.error.is_none());
    });
}

#[gpui::test]
fn google_sign_in_link_callback_and_notification(cx: &mut TestAppContext) {
    let state = cx.new(AppState::for_test);
    state.update(cx, |s, cx| {
        let (key, rx) = connect(s);
        s.start_antigravity_sign_in("acc_g", cx);
        let sent = next(&rx);
        assert_eq!(sent["method"], "antigravity/signIn/start");
        assert_eq!(sent["params"], json!({ "accountId": "acc_g" }));
        let url = "https://accounts.google.com/o/oauth2/v2/auth?state=x";
        let answer = json!({ "flowId": "flow_1", "authorizationUrl": url });
        s.handle_response(&key, id(&sent), Some(answer), None, cx);
        let flow = s.provider_settings.antigravity.sign_in.clone().unwrap();
        assert_eq!(flow.url.as_deref(), Some(url));

        s.complete_antigravity_sign_in(" http://127.0.0.1:9/cb?code=1 ", cx);
        let sent = next(&rx);
        assert_eq!(sent["method"], "antigravity/signIn/complete");
        assert_eq!(
            sent["params"],
            json!({ "flowId": "flow_1", "callbackUrl": "http://127.0.0.1:9/cb?code=1" })
        );
        let mut signing = sample_view();
        signing["accounts"][0]["status"] = json!("signing-in");
        s.handle_response(&key, id(&sent), Some(json!({ "view": signing })), None, cx);
        assert!(s.provider_settings.antigravity.sign_in.is_some());

        let mut done = sample_view();
        done["accounts"][0]["status"] = json!("signed-in");
        s.apply_antigravity_changed(&json!({ "view": done }));
        let page = &s.provider_settings.antigravity;
        assert!(page.sign_in.is_none(), "the finished flow closes the panel");
        assert_eq!(
            page.view.as_ref().unwrap().accounts[0].status,
            crate::provider_settings::antigravity::AccountStatus::SignedIn
        );
    });
}

#[gpui::test]
fn cancel_before_the_link_and_already_signed_in(cx: &mut TestAppContext) {
    let state = cx.new(AppState::for_test);
    state.update(cx, |s, cx| {
        let (key, rx) = connect(s);
        s.start_antigravity_sign_in("acc_g", cx);
        let start = next(&rx);
        s.cancel_antigravity_sign_in(cx);
        assert!(rx.try_recv().is_err(), "no flow id yet: nothing to cancel");
        assert!(s.provider_settings.antigravity.sign_in.is_none());
        let url = "https://accounts.google.com/o/oauth2/v2/auth";
        let answer = json!({ "flowId": "flow_2", "authorizationUrl": url });
        s.handle_response(&key, id(&start), Some(answer), None, cx);
        let cancel = next(&rx);
        assert_eq!(cancel["method"], "antigravity/signIn/cancel");
        assert_eq!(cancel["params"], json!({ "flowId": "flow_2" }));
        assert!(s.provider_settings.antigravity.sign_in.is_none());
        s.handle_response(
            &key,
            id(&cancel),
            Some(json!({ "view": sample_view() })),
            None,
            cx,
        );

        // 已有登录：start 不带链接，面板关闭并重读 view。
        s.start_antigravity_sign_in("acc_g", cx);
        let start = next(&rx);
        s.handle_response(&key, id(&start), Some(json!({ "flowId": "f3" })), None, cx);
        assert!(s.provider_settings.antigravity.sign_in.is_none());
        assert_eq!(next(&rx)["method"], "antigravity/read");
    });
}
