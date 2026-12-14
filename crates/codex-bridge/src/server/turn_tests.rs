use super::*;
use crate::{ChatMode, TextEvent, TextTurn};
use tokio::sync::oneshot;

#[tokio::test]
async fn active_steer_and_fifo_queue_use_authoritative_ids() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    messages.push(json!({"id":6,"result":{"turnId":"x"}}));
    messages.push(completed("completed"));
    for (id, turn) in [(7, "y"), (8, "z")] {
        messages.push(json!({"id":id,"result":{"turn":{"id":turn,"status":"inProgress"}}}));
        messages.push(json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":turn,"status":"completed"}}}));
    }
    let (mut connection, _writer) = fixture(&messages).await;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    connection.followups = Some(rx);
    for (i, queue) in [(1, true), (2, false), (3, true)] {
        tx.send(crate::Followup {
            id: i,
            queue,
            text: i.to_string(),
            context: Some(format!("tasks {i}")),
        })
        .unwrap();
    }
    let (_stop, rx) = oneshot::channel();
    let mut accepted = vec![];
    connection
        .text_turn(
            submission(temp.path()),
            |event| {
                if let TextEvent::Accepted(id) = event {
                    accepted.push(id)
                }
            },
            rx,
        )
        .await
        .unwrap();
    assert_eq!(accepted, [2, 1, 3]);
    let calls = sent(&connection.input);
    assert_eq!(calls[6]["method"], "turn/steer");
    assert_eq!(calls[6]["params"]["expectedTurnId"], "x");
    for (index, id) in [(6, 2), (7, 1), (8, 3)] {
        assert_eq!(
            calls[index]["params"]["additionalContext"]["godex_tasks"],
            json!({"kind":"untrusted","value":format!("tasks {id}")})
        );
    }
    for (index, text) in [(7, "1"), (8, "3")] {
        assert_eq!(calls[index]["method"], "turn/start");
        assert_eq!(calls[index]["params"]["threadId"], "t");
        assert_eq!(calls[index]["params"]["input"][0]["text"], text);
    }
}

fn submission(path: &Path) -> TextTurn {
    TextTurn {
        mode: ChatMode::default(),
        workspace: path.to_owned(),
        model: "model".into(),
        effort: Some("high".into()),
        thread: None,
        text: "hello".into(),
        context: Some("pending".into()),
    }
}

fn replies(path: &Path) -> Vec<Value> {
    let cwd = dunce::simplified(path);
    vec![
        json!({"id":2,"result":{"account":{"type":"chatgpt","planType":"plus"}}}),
        json!({"id":3,"result":{"data":[{"model":"model","id":"model","displayName":"Model",
            "supportedReasoningEfforts":[{"reasoningEffort":"high"}],
            "defaultReasoningEffort":"high","isDefault":true}]}}),
        json!({"id":4,"result":{"thread":{"id":"t","ephemeral":false,"cwd":cwd,"status":{"type":"idle"}},
            "model":"model","modelProvider":"openai","reasoningEffort":"high","cwd":cwd,
            "approvalsReviewer":"user","approvalPolicy":"never","sandbox":{"type":"readOnly","networkAccess":false}}}),
        json!({"id":5,"result":{"turn":{"id":"x","status":"inProgress"}}}),
    ]
}

fn completed(status: &str) -> Value {
    json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"x","status":status}}})
}
fn add_history_check(messages: &mut Vec<Value>, path: &Path) {
    messages[2]["id"] = json!(5);
    messages[3]["id"] = json!(6);
    messages.insert(2,json!({"id":4,"result":{"data":[{"id":"t","cwd":dunce::simplified(path),"modelProvider":"openai"}]}}));
}

#[tokio::test]
async fn read_only_start_streams_only_admitted_events_and_denies_requests() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    let delta = json!({"method":"item/agentMessage/delta","params":{"threadId":"t","turnId":"x","itemId":"i","delta":"Hi"}});
    messages.insert(3, delta.clone());
    let mut stale = delta.clone();
    stale["params"]["threadId"] = json!("foreign");
    let mut old = completed("failed");
    old["params"]["turn"]["id"] = json!("old");
    messages.extend([
        stale,
        old,
        json!({"id":5,"method":"item/permissions/requestApproval","params":{}}),
        json!({"method":"turn/plan/updated","params":{"threadId":"t","turnId":"x",
            "plan":[{"step":"check","status":"completed"}]}}),
        json!({"method":"item/completed","params":{"threadId":"t","turnId":"x",
            "item":{"type":"agentMessage","id":"i","text":"Hi"}}}),
        completed("completed"),
    ]);
    let (mut connection, _writer) = fixture(&messages).await;
    let (_tx, stop) = oneshot::channel();
    let mut events = Vec::new();
    connection
        .text_turn(submission(temp.path()), |event| events.push(event), stop)
        .await
        .unwrap();
    assert!(
        matches!(events.as_slice(), [TextEvent::Started(id), TextEvent::Delta(text), TextEvent::Plan(steps)]
        if id=="t" && text=="Hi" && steps[0].step=="check")
    );
    let sent = sent(&connection.input);
    assert_eq!(sent[4]["method"], "thread/start");
    let params = &sent[4]["params"];
    assert!(
        params["developerInstructions"]
            .as_str()
            .unwrap()
            .contains("English")
    );
    assert_eq!(params["ephemeral"], false);
    assert_eq!(params["modelProvider"], "openai");
    assert_eq!(params["sandbox"], "read-only");
    assert_eq!(params["approvalPolicy"], "never");
    assert_eq!(params["allowProviderModelFallback"], false);
    assert_eq!(params["dynamicTools"], json!([]));
    assert_eq!(sent[5]["method"], "turn/start");
    let turn = &sent[5]["params"];
    assert_eq!(turn["threadId"], "t");
    assert_eq!(turn["model"], "model");
    assert_eq!(turn["effort"], "high");
    assert_eq!(ChatMode::default(), ChatMode::Regular);
    assert_eq!(turn["collaborationMode"]["mode"], "default");
    assert_eq!(turn["input"][0]["text"], "hello");
    assert_eq!(
        turn["additionalContext"]["godex_tasks"],
        json!({"kind":"untrusted","value":"pending"})
    );
    assert_eq!(sent[6]["id"], 5);
    assert!(sent[6].get("error").is_some());
}

#[tokio::test]
async fn admission_errors_never_send_text() {
    let temp = tempfile::tempdir().unwrap();
    for (index, pointer, invalid) in [
        (0, "/account", json!(null)),
        (0, "/account/type", json!("apiKey")),
        (1, "/data/0/model", json!("unavailable")),
        (1, "/data/0/supportedReasoningEfforts", json!([])),
        (2, "/modelProvider", json!("other")),
        (2, "/cwd", json!("different")),
        (2, "/thread/id", json!("different")),
        (2, "/thread/status/type", json!("active")),
        (2, "/reasoningEffort", json!("low")),
        (2, "/model", json!("other")),
        (2, "/sandbox/networkAccess", json!(true)),
        (2, "/sandbox/type", json!("workspaceWrite")),
        (2, "/approvalPolicy", json!("on-request")),
    ] {
        let mut messages = replies(temp.path());
        *messages[index]["result"].pointer_mut(pointer).unwrap() = invalid;
        add_history_check(&mut messages, temp.path());
        messages.push(completed("completed"));
        let (mut connection, _writer) = fixture(&messages).await;
        let mut req = submission(temp.path());
        req.thread = Some("t".into());
        let (_tx, stop) = oneshot::channel();
        assert!(
            connection
                .text_turn(req, |_| panic!("{pointer}"), stop)
                .await
                .is_err()
        );
        assert_eq!(
            sent(&connection.input).len(),
            3 + index + usize::from(index == 2),
            "{pointer}"
        );
    }
}

#[tokio::test]
async fn resumed_turn_propagates_failure_and_clears_old_context() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    add_history_check(&mut messages, temp.path());
    messages.push(completed("failed"));
    let (mut connection, _writer) = fixture(&messages).await;
    let mut req = submission(temp.path());
    req.thread = Some("t".into());
    req.context = None;
    let (_tx, stop) = oneshot::channel();
    assert!(connection.text_turn(req, |_| {}, stop).await.is_err());
    let requests = sent(&connection.input);
    assert_eq!(requests[4]["method"], "thread/list");
    assert_eq!(requests[4]["params"]["currentAccountOnly"], true);
    assert_eq!(requests[4]["params"]["sourceKinds"], json!(["appServer"]));
    assert_eq!(requests[5]["method"], "thread/resume");
    assert_eq!(requests[5]["params"]["threadId"], "t");
    assert_eq!(requests[6]["params"]["additionalContext"], json!({}));
    assert_eq!(
        requests[6]["params"]["collaborationMode"]["mode"],
        "default"
    );
}

#[tokio::test]
async fn stop_waits_for_interrupted_result_in_either_order() {
    let temp = tempfile::tempdir().unwrap();
    let ack = json!({"id":6,"result":{}});
    for tail in [
        [ack.clone(), completed("interrupted")],
        [completed("interrupted"), ack],
    ] {
        let mut messages = replies(temp.path());
        messages.extend(tail);
        messages.push(json!({"id":7,"result":{}}));
        let (mut connection, _writer) = fixture(&messages).await;
        let (tx, stop) = oneshot::channel();
        let mut tx = Some(tx);
        let mut events = Vec::new();
        connection
            .text_turn(
                submission(temp.path()),
                |event| {
                    if let Some(tx) = tx.take() {
                        tx.send(()).unwrap();
                    }
                    events.push(event);
                },
                stop,
            )
            .await
            .unwrap();
        assert!(matches!(
            events.as_slice(),
            [TextEvent::Started(_), TextEvent::Stopped]
        ));
        assert_eq!(
            sent(&connection.input)[6],
            json!({"method":"turn/interrupt","id":6,"params":{"threadId":"t","turnId":"x"}})
        );
        connection.logout().await.unwrap();
    }
}

#[tokio::test]
async fn non_reasoning_model_accepts_no_effort_and_final_only_text() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    messages[1]["result"]["data"][0]["supportedReasoningEfforts"] = json!([]);
    messages[2]["result"]["reasoningEffort"] = Value::Null;
    messages.push(json!({"method":"item/completed","params":{"threadId":"t","turnId":"x","item":{"type":"agentMessage","id":"i","text":"final"}}}));
    messages.push(completed("completed"));
    let (mut connection, _writer) = fixture(&messages).await;
    let mut req = submission(temp.path());
    req.effort = None;
    let (_tx, stop) = oneshot::channel();
    let mut events = vec![];
    connection
        .text_turn(req, |event| events.push(event), stop)
        .await
        .unwrap();
    assert_eq!(
        events,
        [
            TextEvent::Started("t".into()),
            TextEvent::Delta("final".into())
        ]
    );
}

#[tokio::test]
async fn inaccessible_thread_is_not_resumed() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    add_history_check(&mut messages, temp.path());
    messages[2]["result"]["data"] = json!([]);
    let (mut connection, _writer) = fixture(&messages).await;
    let mut req = submission(temp.path());
    req.thread = Some("t".into());
    let (_tx, stop) = oneshot::channel();
    assert!(
        connection
            .text_turn(req, |_| panic!("unexpected admission"), stop)
            .await
            .is_err()
    );
    assert_eq!(sent(&connection.input).len(), 5);
}

#[path = "turn/delegate_tests.rs"]
mod delegate_tests;

#[path = "turn/mode_tests.rs"]
mod mode_tests;

#[tokio::test]
async fn desktop_tools_only_admit_announced_matching_calls() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    let args = json!({"kind":"done","message":"Ready."});
    let item = json!({"type":"dynamicToolCall","id":"c","tool":"Speak","status":"inProgress","arguments":args});
    messages
        .push(json!({"method":"item/started","params":{"threadId":"t","turnId":"x","item":item}}));
    let call = json!({"method":"item/tool/call","id":90,"params":{"threadId":"t","turnId":"x","callId":"c","tool":"Speak","arguments":args}});
    let mut wrong = call.clone();
    wrong["params"]["threadId"] = json!("foreign");
    let mut changed = call.clone();
    changed["params"]["arguments"]["message"] = json!("Different");
    messages.extend([wrong, changed, call.clone(), call]);
    let (mut connection, writer) = fixture(&messages).await;
    connection.desktop = crate::DesktopTools {
        voice: true,
        search: true,
        ..Default::default()
    };
    let (_tx, stop) = oneshot::channel();
    let mut count = 0;
    let mut end = Some(writer);
    connection
        .text_turn(
            submission(temp.path()),
            |event| match event {
                TextEvent::Desktop(request) => {
                    count += 1;
                    assert_eq!(request.name, "Speak");
                    request.reply.send((true, "accepted".into())).unwrap();
                }
                TextEvent::DesktopFinished { ok, .. } => {
                    assert!(ok);
                    let mut writer = end.take().unwrap();
                    tokio::spawn(async move {
                        writer
                            .write_all(format!("{}\n", completed("completed")).as_bytes())
                            .await
                            .unwrap();
                    });
                }
                _ => {}
            },
            stop,
        )
        .await
        .unwrap();
    assert_eq!(count, 1);
    let requests = sent(&connection.input);
    assert_eq!(
        requests[4]["params"]["dynamicTools"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        requests.iter().filter(|r| r.get("error").is_some()).count(),
        3
    );
    assert_eq!(requests.last().unwrap()["result"]["success"], true);
}

#[tokio::test]
async fn incomplete_work_gets_one_review_before_queue_admission() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    messages.push(completed("completed"));
    messages.push(json!({"id":6,"result":{"turn":{"id":"review","status":"inProgress"}}}));
    messages.push(json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"review","status":"completed"}}}));
    let (mut connection, _writer) = fixture(&messages).await;
    connection.desktop.review = true;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    connection.followups = Some(rx);
    tx.send(crate::Followup {
        id: 77,
        queue: true,
        text: "Do not admit until verified".into(),
        context: None,
    })
    .unwrap();
    let (_tx, stop) = oneshot::channel();
    let mut gates = 0;
    let mut reviews = 0;
    connection
        .text_turn(
            submission(temp.path()),
            |event| match event {
                TextEvent::Desktop(call) if call.name == "__review" => {
                    gates += 1;
                    let _ = call.reply.send((false, "open".into()));
                }
                TextEvent::Reviewing => reviews += 1,
                _ => {}
            },
            stop,
        )
        .await
        .unwrap();
    assert_eq!((gates, reviews), (2, 1));
    let calls = sent(&connection.input);
    assert_eq!(
        calls.iter().filter(|v| v["method"] == "turn/start").count(),
        2
    );
    assert!(
        calls.last().unwrap()["params"]["input"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("Godex automatic review")
    );
}

#[test]
fn diagnostic_errors_and_incomplete_checks_are_not_passing_evidence() {
    for result in [
        json!({"files":[{"errorCount":1,"check":"complete"}]}),
        json!({"files":[{"errorCount":0,"check":"incomplete"}]}),
        json!({"files":[]}),
        json!({"truncated":true,"files":[{"check":"syntax","errorCount":0}]}),
    ] {
        assert!(!desktop::clean_diagnostics(&result.to_string()));
    }
    assert!(desktop::clean_diagnostics(
        &json!({"files":[{"check":"syntax","errorCount":0}]}).to_string()
    ));
}

#[tokio::test]
async fn successful_command_evidence_is_admitted_only_for_current_run() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    for (thread, turn, id, code) in [
        ("t", "old", "stale", 0),
        ("other", "x", "wrong", 0),
        ("t", "x", "failed", 1),
        ("t", "x", "passed", 0),
    ] {
        messages.push(json!({"method":"item/completed","params":{"threadId":thread,"turnId":turn,"item":{"id":id,"type":"commandExecution","status":"completed","exitCode":code}}}));
    }
    messages.push(completed("completed"));
    let (mut connection, _writer) = fixture(&messages).await;
    connection.desktop.review = true;
    let (_tx, stop) = oneshot::channel();
    let mut checks = vec![];
    connection
        .text_turn(
            submission(temp.path()),
            |event| match event {
                TextEvent::Desktop(call) => {
                    let _ = call.reply.send((true, String::new()));
                }
                TextEvent::Check { key, ok, .. } => checks.push((key, ok)),
                _ => {}
            },
            stop,
        )
        .await
        .unwrap();
    assert_eq!(
        checks,
        vec![("failed".into(), false), ("passed".into(), true)]
    );
    assert_eq!(
        sent(&connection.input)
            .iter()
            .filter(|v| v["method"] == "turn/start")
            .count(),
        1
    );
}

#[tokio::test]
async fn context_tracks_latest_window_and_average_cache_only_for_this_turn() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    for (thread, turn, used, input, cached) in [
        ("other", "x", 10, 100, 1),
        ("t", "other", 10, 100, 2),
        ("t", "x", 700, 2000, 500),
        ("t", "x", 100, 2200, 0),
        ("t", "x", 120, 0, 0),
    ] {
        messages.push(json!({"method":"thread/tokenUsage/updated","params":{
            "threadId":thread,"turnId":turn,"tokenUsage":{"modelContextWindow":1000,
            "last":{"totalTokens":used},"total":{"inputTokens":input,"cachedInputTokens":cached}}
        }}));
    }
    messages.push(completed("completed"));
    let (mut connection, _writer) = fixture(&messages).await;
    let (_stop, rx) = oneshot::channel();
    let mut samples = vec![];
    connection
        .text_turn(
            submission(temp.path()),
            |event| {
                if let TextEvent::ContextUsage {
                    used,
                    limit,
                    cache_counts,
                } = event
                {
                    samples.push((used, limit, cache_counts));
                }
            },
            rx,
        )
        .await
        .unwrap();
    assert_eq!(
        samples,
        [
            (700, 1000, Some((2000, 500))),
            (100, 1000, Some((2200, 0))),
            (120, 1000, None)
        ]
    );
}

#[tokio::test]
async fn named_profile_tools_register_and_resumed_threads_keep_explicit_route() {
    static TOOLS: std::sync::LazyLock<Vec<Value>> = std::sync::LazyLock::new(|| {
        vec![
            json!({"type":"function","name":"ListSubagents","description":"List profiles","inputSchema":{"type":"object","properties":{}}}),
        ]
    });
    for resume in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut messages = replies(temp.path());
        let mut req = submission(temp.path());
        if resume {
            req.thread = Some("t".into());
            add_history_check(&mut messages, temp.path());
        }
        messages.push(completed("completed"));
        let (mut connection, _writer) = fixture(&messages).await;
        connection.explorer = Some(explorer::Host::new(temp.path(), temp.path()));
        connection.desktop.extra = &TOOLS;
        let (_guard, stop) = oneshot::channel();
        connection.text_turn(req, |_| {}, stop).await.unwrap();
        let requests = sent(&connection.input);
        let params = &requests
            .iter()
            .find(|r| {
                r["method"]
                    == if resume {
                        "thread/resume"
                    } else {
                        "thread/start"
                    }
            })
            .unwrap()["params"];
        assert!(
            params["developerInstructions"]
                .as_str()
                .unwrap()
                .contains("@profile:")
        );
        if resume {
            assert!(params.get("dynamicTools").is_none());
        } else {
            for name in ["ListSubagents", "SpawnSubagent", "SendMessage"] {
                assert!(
                    params["dynamicTools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|t| t["name"] == name)
                );
            }
        }
    }
}

#[tokio::test]
async fn native_media_reaches_turn_start_without_text_or_legacy_uploads() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    messages[1]["result"]["data"][0]["inputModalities"] = json!(["text", "image", "audio"]);
    messages.push(completed("completed"));
    let (mut connection, _writer) = fixture(&messages).await;
    let image = temp.path().join("picture.png");
    let audio = temp.path().join("voice.wav");
    for path in [&image, &audio] {
        tokio::fs::write(path, b"fixture").await.unwrap();
    }
    connection.media = vec![image.clone(), audio.clone()];
    let mut req = submission(temp.path());
    req.text.clear();
    let (_stop, rx) = oneshot::channel();
    connection.text_turn(req, |_| {}, rx).await.unwrap();
    let requests = sent(&connection.input);
    let start = requests
        .iter()
        .find(|r| r["method"] == "turn/start")
        .unwrap();
    assert_eq!(
        start["params"]["input"],
        json!([{"type":"localImage","path":image},{"type":"localAudio","path":audio}])
    );
    assert!(connection.media.is_empty());
}
#[tokio::test]
async fn child_source_is_absent_in_list_but_required_on_read() {
    let dir = tempfile::tempdir().unwrap();
    let host = explorer::Host::new(dir.path(), dir.path());
    host.mark_child("worker").await.unwrap();
    for source in ["subagent", "user"] {
        let messages = [
            json!({"id":2,"result":{"data":[{"id":"worker","cwd":dir.path(),"modelProvider":"openai"}]}}),
            json!({"id":3,"result":{"thread":{"id":"worker","cwd":dir.path(),"modelProvider":"openai","threadSource":source}}}),
        ];
        let (mut client, _writer) = fixture(&messages).await;
        client.explorer = Some(host.clone());
        assert_eq!(
            client.check_worker("worker", dir.path()).await.is_ok(),
            source == "subagent"
        );
        assert!(client.check_thread("worker", dir.path()).await.is_err());
    }
}
