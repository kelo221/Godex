use super::*;
use tokio::io::AsyncWriteExt;

const URL: &str = "https://auth.openai.com/oauth/authorize?response_type=code&redirect_uri=http%3A%2F%2F127.0.0.1%3A1455%2Fauth%2Fcallback&state=example&code_challenge=example&code_challenge_method=S256";

fn login_response(url: &str) -> Value {
    json!({"id":2,"result":{"type":"chatgpt","loginId":"new","authUrl":url}})
}

fn completion(id: &str, success: bool) -> Value {
    json!({"method":"account/login/completed","params":{"loginId":id,"success":success}})
}

async fn fixture(
    messages: &[Value],
) -> (
    Connection<tokio::io::DuplexStream, Vec<u8>>,
    tokio::io::DuplexStream,
) {
    let (reader, mut writer) = tokio::io::duplex(8192);
    let init = json!({"id":1,"result":{"codexHome":"home"}});
    for msg in std::iter::once(&init).chain(messages) {
        writer
            .write_all(format!("{msg}\n").as_bytes())
            .await
            .unwrap();
    }
    let connection = Connection::initialize(reader, Vec::new(), "home".into())
        .await
        .unwrap();
    (connection, writer)
}

fn sent(bytes: &[u8]) -> Vec<Value> {
    serde_json::Deserializer::from_slice(bytes)
        .into_iter()
        .map(|message| message.unwrap())
        .collect()
}

#[tokio::test]
async fn expired_resets_still_report_the_servers_last_usage() {
    let (mut connection, _writer) = fixture(&[
        json!({"method":"account/rateLimits/updated","params":{"rateLimits":{"primary":{"usedPercent":0}}}}),
        json!({"id":2,"result":{"rateLimitsByLimitId":{"codex":{
            "limitId":null,"primary":{"usedPercent":100,"windowDurationMins":10080,"resetsAt":1700000000}
        }}}}),
    ]).await;
    let weekly = connection.rate_limits().await.unwrap().weekly().unwrap();
    assert_eq!(weekly.resets_at, Some(1700000000));
    assert_eq!(weekly.remaining_percent(), 0);
}

#[tokio::test(start_paused = true)]
async fn interrupted_or_malformed_usage_responses_require_reconnect() {
    for messages in [
        vec![],
        vec![json!({"id":9,"error":{"code":-32603,"message":"wrong request"}})],
        vec![json!({"id":2,"error":null})],
        vec![json!({"id":2,"error":{"code":-32603,"message":"conflicting response"},"result":{}})],
    ] {
        let (mut connection, _writer) = fixture(&messages).await;
        assert!(connection.rate_limits().await.is_err());
        assert!(connection.catalog().await.is_err());
        assert_eq!(sent(&connection.input).len(), 3);
    }
}

#[tokio::test]
async fn usage_failure_leaves_the_connection_ready_for_discovery() {
    let (mut connection, _writer) = fixture(&[
        json!({"id":2,"error":{"code":-32603,"message":"usage unavailable"}}),
        json!({"id":3,"result":{"data":[],"nextCursor":null}}),
    ])
    .await;
    assert!(connection.rate_limits().await.is_err());
    assert!(connection.catalog().await.is_ok());
    let requests = sent(&connection.input);
    assert_eq!(
        requests[2],
        json!({"method":"account/rateLimits/read","id":2,"params":{"excludeResetCreditDetails":true}})
    );
    assert_eq!(requests[3]["method"], "model/list");
}

#[tokio::test]
async fn login_requires_matching_notification_and_rejects_server_requests() {
    let mut request = completion("new", false);
    request["id"] = json!(90);
    let (mut connection, _writer) = fixture(&[
        login_response(URL),
        completion("old", false),
        json!({"method":"account/updated","params":{}}),
        request,
        completion("new", true),
        json!({"id":3,"result":{}}),
    ])
    .await;
    let mut opened = false;
    connection
        .login(|url| {
            assert_eq!(url, URL);
            opened = true;
            Ok(())
        })
        .await
        .unwrap();
    assert!(opened);
    connection.logout().await.unwrap();
    let messages = sent(&connection.input);
    assert_eq!(messages[1]["method"], "initialized");
    assert_eq!(messages[3]["id"], 90);
    assert_eq!(messages[3]["error"]["code"], -32601);
    assert_eq!(messages[4]["method"], "account/logout");
}

#[tokio::test]
async fn unexpected_response_and_auth_type_never_open_browser() {
    for reply in [
        json!({"id":9,"result":login_response(URL)["result"]}),
        json!({"id":2,"error":{"code":-32602,"message":URL}}),
        json!({"id":2,"result":{"type":"apiKey","authUrl":URL,"loginId":"new"}}),
        json!({"id":2,"result":{"type":"chatgpt","authUrl":URL,"loginId":null}}),
    ] {
        let (mut connection, _writer) = fixture(&[reply]).await;
        let error = connection
            .login(|_| panic!("unexpected browser call"))
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("https"));
    }
}

#[tokio::test]
async fn login_never_exposes_untrusted_links_or_errors() {
    for invalid in [
        URL.replace("https:", "http:"),
        URL.replace("auth.openai.com", "auth.openai.com.invalid"),
        URL.replace("auth.openai.com", "name@auth.openai.com"),
        URL.replace("authorize", "other"),
        URL.replace("127.0.0.1", "example.invalid"),
        format!("{URL}&redirect_uri=https://example.invalid"),
        format!("{URL}#fragment"),
    ] {
        let (mut connection, _writer) = fixture(&[login_response(&invalid)]).await;
        let error = connection
            .login(|_| panic!("unexpected browser call"))
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("https"));
        assert_eq!(sent(&connection.input)[3]["params"]["loginId"], "new");
    }
    let mut failed = completion("new", false);
    failed["params"]["error"] = json!(URL);
    let (mut connection, _writer) = fixture(&[login_response(URL), failed]).await;
    let error = connection.login(|_| Ok(())).await.unwrap_err();
    assert!(!error.to_string().contains("https"));
    let (mut connection, _writer) = fixture(&[login_response(URL)]).await;
    let error = connection
        .login(|url| Err(Error::other(url)))
        .await
        .unwrap_err();
    assert!(!error.to_string().contains("https"));
    assert_eq!(sent(&connection.input)[3]["method"], "account/login/cancel");
}

#[tokio::test(start_paused = true)]
async fn timeout_cancels_active_login_and_interruption_requires_new_process() {
    let (mut connection, _writer) = fixture(&[login_response(URL), completion("old", true)]).await;
    assert!(connection.login(|_| Ok(())).await.is_err());
    assert_eq!(
        sent(&connection.input)[3],
        json!({"method":"account/login/cancel","id":3,"params":{"loginId":"new"}})
    );
    let (mut connection, _writer) = fixture(&[login_response(URL)]).await;
    assert!(
        timeout(Duration::from_secs(1), connection.login(|_| Ok(())))
            .await
            .is_err()
    );
    assert!(connection.logout().await.is_err());
    assert_eq!(sent(&connection.input).len(), 3);
}

#[tokio::test]
async fn discovery_consumes_all_pages_and_rejects_cyclic_cursors() {
    let first = json!({"id":2,"result":{"data":[{"model":"a","supportedReasoningEfforts":[{"reasoningEffort":"low"}]}],"nextCursor":"page2"}});
    let mut last = json!({"id":3,"result":{"data":[{"model":"b","supportedReasoningEfforts":[]}],"nextCursor":null}});
    let (mut connection, _writer) = fixture(&[first.clone(), last.clone()]).await;
    let catalog = connection.catalog().await.unwrap();
    assert_eq!(
        catalog.models().map(|m| m.0).collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(sent(&connection.input)[3]["params"]["cursor"], "page2");
    last["result"]["nextCursor"] = json!("page2");
    let (mut connection, _writer) = fixture(&[first, last]).await;
    assert!(connection.catalog().await.is_err());
}

#[path = "question_tests.rs"]
mod question_tests;
#[path = "turn_tests.rs"]
mod turns;
