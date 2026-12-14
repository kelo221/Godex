use super::*;
use tokio::sync::oneshot;

#[tokio::test]
#[ignore = "requires installed agy and an existing account; no session/prompt"]
async fn installed_agy_handshake_without_prompt() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = tokio::fs::canonicalize(dir.path()).await?;
    let cwd = dunce::simplified(&path).to_str().unwrap();
    let model = match std::env::var("GODEX_HANDSHAKE_VARIANT") {
        Ok(id) => id,
        Err(_) => crate::agy::parse_models(&crate::agy::query(&["models"]).await?)?[0]
            .0
            .clone(),
    };
    let mut req = TextTurn {
        workspace: cwd.into(),
        model,
        text: String::new(),
        ..request()
    };
    // The second process must load the empty session created by the first.
    for _ in 0..2 {
        let (child, mut acp) = start(cwd).await?;
        let session = timeout(SETUP_TIMEOUT, acp.prepare(&req, cwd)).await??;
        drop(acp);
        shutdown(child).await?;
        req.thread = Some(session);
    }
    Ok(())
}

fn request() -> TextTurn {
    TextTurn {
        workspace: std::env::temp_dir(),
        thread: None,
        model: "fixture-high".into(),
        mode: crate::ChatMode::Plan,
        effort: None,
        text: "question".into(),
        context: None,
    }
}

fn chunk(session: &str, text: &str) -> Value {
    json!({"method":"session/update","params":{"sessionId":session,
        "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}}})
}

fn setup() -> Vec<Value> {
    vec![
        json!({"id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}),
        chunk("s", "history"),
        json!({"id":2,"result":{"sessionId":"s","models":{"availableModels":[{"modelId":"fixture-high"}]}}}),
        json!({"id":3,"result":{}}),
        json!({"id":4,"result":{"configOptions":[
            {"id":"model","currentValue":"fixture"},
            {"id":"thought_level","currentValue":"high"},
            {"id":"mode","currentValue":"plan"}]}}),
    ]
}

fn fixture(mut messages: Vec<Value>) -> Acp<std::io::Cursor<Vec<u8>>, Vec<u8>> {
    let mut bytes = Vec::new();
    for msg in &mut messages {
        msg["jsonrpc"] = json!("2.0");
        serde_json::to_writer(&mut bytes, msg).unwrap();
        bytes.push(b'\n');
    }
    Acp {
        explorer: false,
        output: std::io::Cursor::new(bytes),
        input: vec![],
    }
}

fn sent(input: &[u8]) -> Vec<Value> {
    serde_json::Deserializer::from_slice(input)
        .into_iter()
        .map(|message| message.unwrap())
        .collect()
}

#[tokio::test]
async fn new_and_resumed_sessions_stream_only_new_text_and_deny_requests() {
    for resume in [false, true] {
        let mut req = request();
        req.thread = resume.then(|| "s".into());
        let mut msgs = setup();
        msgs.extend([
            chunk("stale", "wrong"),
            json!({"id":5,"method":"session/request_permission","params":{"sessionId":"s"}}),
            json!({"id":"tool","method":"terminal/create","params":{}}),
            chunk("s", "hi"),
            chunk("s", "!"),
            json!({"id":5,"result":{"stopReason":"end_turn"}}),
        ]);
        let mut acp = fixture(msgs);
        let (_tx, stop) = oneshot::channel();
        let mut events = Vec::new();
        acp.run(&req, "cwd", |e| events.push(e), stop)
            .await
            .unwrap();
        assert_eq!(
            events,
            vec![
                TextEvent::Started("s".into()),
                TextEvent::Delta("hi".into()),
                TextEvent::Delta("!".into())
            ]
        );
        let out = sent(&acp.input);
        assert_eq!(
            out[1]["method"],
            if resume {
                "session/load"
            } else {
                "session/new"
            }
        );
        assert_eq!(out[1]["params"]["cwd"], "cwd");
        assert_eq!(
            out[1]["params"]["sessionId"].as_str(),
            req.thread.as_deref()
        );
        assert_eq!(out[2]["params"]["modelId"], req.model);
        assert_eq!(out[3]["params"]["value"], "plan");
        assert_eq!(out[4]["method"], "session/prompt");
        assert_eq!(
            out[4]["params"]["prompt"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["text"],
            req.text
        );
        assert_eq!(out[5]["result"]["outcome"]["outcome"], "cancelled");
        assert_eq!(out[6]["error"]["code"], -32601);
    }
}

#[tokio::test]
async fn failed_load_unavailable_model_or_wrong_effort_never_sends_prompt() {
    for (index, path, bad) in [
        (0, "/result/agentCapabilities/loadSession", json!(false)),
        (2, "/result/sessionId", json!("different")),
        (2, "/result/models/availableModels", json!([])),
        (4, "/result/configOptions/1/currentValue", json!("low")),
        (
            4,
            "/result/configOptions/2/currentValue",
            json!("accept-edits"),
        ),
    ] {
        let mut req = request();
        req.thread = Some("s".into());
        let mut msgs = setup();
        *msgs[index].pointer_mut(path).unwrap() = bad;
        let mut acp = fixture(msgs);
        let (_tx, stop) = oneshot::channel();
        assert!(acp.run(&req, "cwd", |_| panic!(), stop).await.is_err());
        assert!(
            sent(&acp.input)
                .iter()
                .all(|v| v["method"] != "session/prompt" && v["method"] != "session/new")
        );
    }
}

#[tokio::test]
async fn stop_after_admission_cancels_the_session_and_suppresses_late_text() {
    let mut msgs = setup();
    msgs.push(chunk("s", "late"));
    let mut acp = fixture(msgs);
    let (tx, stop) = oneshot::channel();
    let mut cancel = Some(tx);
    let mut events = Vec::new();
    acp.run(
        &request(),
        "cwd",
        |e| {
            events.push(e);
            if let Some(tx) = cancel.take() {
                tx.send(()).unwrap();
            }
        },
        stop,
    )
    .await
    .unwrap();
    assert_eq!(
        events,
        vec![TextEvent::Started("s".into()), TextEvent::Stopped]
    );
    let out = sent(&acp.input);
    assert_eq!(
        out[5],
        json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"s"}})
    );
}

#[tokio::test]
async fn no_retry_after_empty_or_failed_response() {
    for msg in [
        json!({"id":5,"result":{"stopReason":"end_turn"}}),
        json!({"id":5,"error":{"code":-32000,"message":"private details"}}),
    ] {
        let mut msgs = setup();
        msgs.push(msg);
        let mut acp = fixture(msgs);
        let (_tx, stop) = oneshot::channel();
        let err = acp.run(&request(), "cwd", |_| {}, stop).await.unwrap_err();
        assert!(!err.to_string().contains("private details"));
        assert_eq!(sent(&acp.input).len(), 5);
    }
}

fn graph_pair() -> (Value, Value) {
    let args = json!({"ServerName":"codegraph","ToolName":"codegraph_explore","Arguments":{"query":"renderer"}});
    let mut call = json!({"sessionUpdate":"tool_call","toolCallId":"c","name":"call_mcp_tool",
        "args":args,"rawInput":args,"status":"in_progress","kind":"execute","title":"MCP Tool codegraph_explore"});
    let update = json!({"method":"session/update","params":{"sessionId":"s","update":call}});
    call["status"] = json!("pending");
    let permission = json!({"id":7,"method":"session/request_permission","params":{"sessionId":"s","toolCall":call,
        "options":[{"optionId":"yes","kind":"allow_once"},{"optionId":"no","kind":"reject_once"}]}});
    (update, permission)
}

#[tokio::test]
async fn explorer_grants_only_one_matching_codegraph_read() {
    for case in [
        "valid", "direct", "stale", "missing", "changed", "shell", "write", "server", "path",
        "always", "replay", "alias",
    ] {
        let (mut update, mut permission) = graph_pair();
        let p = &mut permission["params"];
        match case {
            "stale" => p["sessionId"] = json!("foreign"),
            "changed" => p["toolCall"]["rawInput"]["Arguments"]["query"] = json!("other"),
            "always" => p["options"][0]["kind"] = json!("allow_always"),
            "alias" => p["options"][1]["optionId"] = json!("yes"),
            _ => {}
        }
        for call in [&mut update["params"]["update"], &mut p["toolCall"]] {
            if case == "shell" {
                call["name"] = json!("run_command");
            }
            for field in ["args", "rawInput"] {
                match case {
                    "path" => call[field]["Arguments"]["projectPath"] = json!("elsewhere"),
                    "server" => call[field]["ServerName"] = json!("other"),
                    "write" => call[field]["ToolName"] = json!("write_file"),
                    _ => {}
                }
            }
        }
        let mut messages = setup();
        if case != "missing" {
            let mut pending = update.clone();
            pending["params"]["update"]["sessionUpdate"] = json!("tool_call_update");
            pending["params"]["update"]["status"] = json!("pending");
            messages.push(update);
            messages.push(pending);
        }
        messages.push(permission.clone());
        if case == "replay" {
            permission["id"] = json!(8);
            messages.push(permission);
        }
        messages.push(chunk("s", "done"));
        messages.push(json!({"id":5,"result":{"stopReason":"end_turn"}}));
        let mut acp = fixture(messages);
        acp.explorer = case != "direct";
        let (_tx, stop) = oneshot::channel();
        let result = acp.run(&request(), "cwd", |_| {}, stop).await;
        let output = sent(&acp.input);
        if case == "valid" {
            assert!(output.iter().any(
                |v| v["method"] == "session/prompt" && v.to_string().contains("worktree root")
            ));
        }
        let grants = output
            .iter()
            .filter(|v| v["result"]["outcome"]["optionId"] == "yes")
            .count();
        assert_eq!(
            grants,
            usize::from(matches!(case, "valid" | "replay")),
            "{case}"
        );
        if matches!(case, "valid" | "direct") {
            result.unwrap();
        } else {
            assert!(
                result
                    .unwrap_err()
                    .get_ref()
                    .unwrap()
                    .is::<PermissionBlocked>(),
                "{case}"
            );
        }
    }
}

#[tokio::test]
async fn graph_reads_are_scoped_and_bound_to_the_announced_arguments() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("project");
    let tree = workspace.join(".trees").join("review");
    tokio::fs::create_dir_all(&tree).await.unwrap();
    let cwd = tokio::fs::canonicalize(&workspace).await.unwrap();
    for (name, mut args, valid) in [
        ("explore", json!({"query":"render","maxFiles":5}), true),
        (
            "explore",
            json!({"query":"src/render.rs:48-155","projectPath":tree.to_string_lossy().replace('\\',"/")}),
            true,
        ),
        (
            "node",
            json!({"file":"src/lib.rs","includeCode":true}),
            true,
        ),
        ("search", json!({"query":"render","limit":10}), true),
        ("callers", json!({"symbol":"render"}), true),
        ("callees", json!({"symbol":"render"}), true),
        ("impact", json!({"symbol":"render","depth":2}), true),
        ("status", json!({}), true),
        ("files", json!({"path":"src","maxDepth":2}), true),
        ("node", json!({"file":"../secret"}), false),
        ("explore", json!({"query":"render","extra":true}), false),
        ("sync", json!({}), false),
        ("status", json!({"projectPath":root.path()}), false),
    ] {
        if args.get("projectPath").is_none() {
            args["projectPath"] = json!(tree);
        }
        let (mut update, mut permission) = graph_pair();
        for call in [
            &mut update["params"]["update"],
            &mut permission["params"]["toolCall"],
        ] {
            for field in ["args", "rawInput"] {
                call[field]["ToolName"] = json!(format!("codegraph_{name}"));
                call[field]["Arguments"] = args.clone();
            }
        }
        let mut grants = GraphPermissions::default();
        grants.observe(&update["params"]["update"]);
        assert_eq!(
            grants
                .take_once(&permission["params"], &cwd)
                .await
                .is_some(),
            valid,
            "{name} {args}"
        );
        assert!(
            grants
                .take_once(&permission["params"], &cwd)
                .await
                .is_none()
        );
    }
}

#[tokio::test]
async fn steering_waits_for_cancel_then_prompts_same_acp_session() {
    let mut messages = setup();
    messages.extend([
        json!({"id":5,"result":{"stopReason":"cancelled"}}),
        chunk("s", "corrected"),
        json!({"id":6,"result":{"stopReason":"end_turn"}}),
    ]);
    let mut acp = fixture(messages);
    let (_tx, stop) = oneshot::channel();
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    tx.try_send("Use CodeGraph".to_string()).unwrap();
    acp.run_with_inbox(&request(), "cwd", |_| {}, stop, Some(rx))
        .await
        .unwrap();
    let out = sent(&acp.input);
    assert_eq!(out[5]["method"], "session/cancel");
    assert_eq!(out[6]["method"], "session/prompt");
    assert_eq!(out[6]["params"]["sessionId"], "s");
    assert!(out[6].to_string().contains("Use CodeGraph"));
}
