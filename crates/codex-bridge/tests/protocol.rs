use godex_codex_bridge::{Account, Catalog, Delegation, Role, Session};
use serde_json::json;

#[test]
fn handshake_checks_home_before_discovery() {
    let mut session = Session::new("isolated".into());
    let init = session.initialize().unwrap();
    assert_eq!(init["method"], "initialize");
    assert!(session.initialize().is_err());
    assert!(session.account().is_err());
    assert!(
        session
            .accept_initialization(&json!({"codexHome":"other"}))
            .is_err()
    );
    assert!(session.account().is_err());
}

#[test]
fn login_and_read_never_require_or_return_api_credentials() {
    let mut session = Session::new("isolated".into());
    session.initialize().unwrap();
    assert_eq!(
        session
            .accept_initialization(&json!({"codexHome":"isolated"}))
            .unwrap()["method"],
        "initialized"
    );
    assert_eq!(session.account().unwrap()["method"], "account/read");
    assert_eq!(
        session.login().unwrap()["params"],
        json!({"type":"chatgpt"})
    );
    assert_eq!(
        session.cancel_login("active").unwrap(),
        json!({"id":4,"method":"account/login/cancel","params":{"loginId":"active"}})
    );
    assert_eq!(
        session.logout().unwrap(),
        json!({"id":5,"method":"account/logout"})
    );
    assert_eq!(
        session.models(Some("next")).unwrap(),
        json!({"id":6,"method":"model/list","params":{"cursor":"next","includeHidden":false}})
    );
    assert_eq!(
        Account::parse(&json!({"account":null})).unwrap(),
        Account::SignedOut
    );
    assert!(Account::parse(&json!({"account":{"type":"apiKey"}})).is_err());
    assert!(Account::parse(&json!({})).is_err());
    assert_eq!(
        Account::parse(&json!({"account":{"type":"chatgpt","planType":"plus"}})).unwrap(),
        Account::ChatGpt {
            plan: "plus".into()
        }
    );
}

#[test]
fn explorer_is_a_restricted_leaf_with_its_own_model() {
    let mut catalog = Catalog::default();
    catalog.append(&json!({"data":[{"model":"light","supportedReasoningEfforts":[{"reasoningEffort":"low"}]}],"nextCursor":null})).unwrap();
    let explorer = Delegation::new(Role::Explorer, "light", "low");
    let worker = Delegation::new(Role::Worker, "light", "low");
    let parent = worker.child(&catalog, None, false).unwrap();
    let leaf = explorer.child(&catalog, Some(&parent), false).unwrap();
    let params = leaf.start_params("workspace");
    assert_eq!(params["model"], "light");
    assert_eq!(params["config"]["model_reasoning_effort"], "low");
    assert_eq!(params["sandbox"], "read-only");
    assert_eq!(params["approvalPolicy"], "never");
    assert_eq!(params["ephemeral"], true);
    assert_eq!(params["allowProviderModelFallback"], false);
    assert_eq!(
        params["config"]["features"]["request_permissions_tool"],
        false
    );
    assert_eq!(params["dynamicTools"], json!([]));
    assert_eq!(params["config"]["agents"]["enabled"], false);
    assert_eq!(params["config"]["features"]["multi_agent_v2"], false);
    assert!(worker.child(&catalog, Some(&parent), false).is_err());
    assert!(explorer.child(&catalog, Some(&leaf), false).is_err());
    assert!(
        Delegation::new(Role::Worker, "missing", "low")
            .child(&catalog, None, false)
            .is_err()
    );
    assert!(
        Delegation::new(Role::Explorer, "light", "high")
            .child(&catalog, None, false)
            .is_err()
    );
    assert_eq!(
        worker
            .child(&catalog, None, true)
            .unwrap()
            .start_params("workspace")["sandbox"],
        "read-only"
    );
}
