use super::*;

#[tokio::test]
async fn restricted_explorer_collects_only_its_turn_and_rejects_escalation() {
    let mut catalog = Catalog::default();
    catalog.append(&json!({"data":[{"model":"light","supportedReasoningEfforts":[{"reasoningEffort":"low"}]}]})).unwrap();
    let child = Delegation::new(Role::Explorer, "light", "low")
        .child(&catalog, None, true)
        .unwrap()
        .verify(
            &json!({
                "thread":{"id":"leaf","ephemeral":true},"cwd":"workspace",
                "model":"light","reasoningEffort":"low","approvalPolicy":"never",
                "approvalsReviewer":"user","sandbox":{"type":"readOnly","networkAccess":false}
            }),
            "workspace".into(),
            None,
        )
        .unwrap();
    let mut frames = vec![
        json!({"id":1,"result":{"codexHome":"home"}}),
        json!({"id":2,"result":{"turn":{"id":"x","status":"inProgress"}}}),
        json!({"id":3,"result":{"turnId":"x"}}),
        json!({"method":"item/completed","params":{"threadId":"leaf","turnId":"x","item":{"type":"collabAgentToolCall","receiverThreadIds":["sub"],"agentsStates":{"sub":{"status":"completed","message":"nested"}}}}}),
        json!({"method":"turn/completed","params":{"threadId":"leaf","turn":{"id":"x","status":"completed"}}}),
    ];
    for expected in ["x", "old"] {
        frames[2]["result"]["turnId"] = json!(expected);
        let input = frames.iter().map(|m| format!("{m}\n")).collect::<String>();
        let mut c = Connection::initialize(input.as_bytes(), Vec::new(), "home".into())
            .await
            .unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        tx.try_send("check mesh".into()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let host = Host::new(dir.path(), dir.path());
        let mut pipe = progress::Pipe::default();
        let mut job = progress::Job::new(
            &host,
            &pipe,
            "parent",
            dir.path(),
            "job",
            None,
            &ExplorerProfile::Codex {
                model: "light".into(),
                effort: "low".into(),
            },
            None,
        )
        .unwrap();
        job.test_inbox(rx);
        job.run(async {
            assert_eq!(c.explore(&child, "read").await.is_ok(), expected == "x");
            ("job".into(), json!({}))
        })
        .await;
        let sent = String::from_utf8(c.input).unwrap();
        let rpc: Value = serde_json::from_str(sent.lines().nth(3).unwrap()).unwrap();
        assert_eq!(rpc["method"], "turn/steer");
        assert_eq!(rpc["params"]["threadId"], "leaf");
        assert_eq!(rpc["params"]["expectedTurnId"], "x");
        if expected == "x" {
            assert!(
                matches!(pipe.rx.try_recv(),Ok(TextEvent::WorkerProgress{activity,..}) if activity=="Correction queued")
            );
            assert!(
                matches!(pipe.rx.try_recv(),Ok(TextEvent::WorkerProgress{activity,..}) if activity=="Correction accepted")
            );
            assert!(
                matches!(pipe.rx.try_recv(),Ok(TextEvent::WorkerChild{item:crate::TurnText::Agent{report,..},..}) if report=="nested")
            );
        }
    }
    let messages = [
        json!({"id":1,"result":{"codexHome":"home"}}),
        json!({"method":"item/completed","params":{"threadId":"leaf","turnId":"x","item":{"type":"agentMessage","text":"early"}}}),
        json!({"id":2,"result":{"turn":{"id":"x","status":"inProgress"}}}),
        json!({"method":"item/commandExecution/requestApproval","id":9,"params":{"threadId":"leaf","turnId":"x","itemId":"i","command":"cargo build"}}),
        json!({"method":"item/completed","params":{"threadId":"leaf","turnId":"old","item":{"type":"agentMessage","text":"stale"}}}),
        json!({"method":"item/completed","params":{"threadId":"leaf","turnId":"x","item":{"type":"agentMessage","text":"done"}}}),
        json!({"method":"turn/completed","params":{"threadId":"leaf","turn":{"id":"x","status":"completed"}}}),
    ];
    let input = messages
        .iter()
        .map(|m| format!("{m}\n"))
        .collect::<String>();
    let mut connection = Connection::initialize(input.as_bytes(), Vec::new(), "home".into())
        .await
        .unwrap();
    assert_eq!(
        connection.explore(&child, "read").await.unwrap(),
        "early\ndone"
    );
    let sent: Vec<Value> = String::from_utf8(connection.input)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(sent[2]["params"]["threadId"], "leaf");
    assert_eq!(sent[2]["params"]["effort"], "low");
    assert_eq!(sent[3]["id"], 9);
    assert!(sent[3].get("error").is_some());
}

fn pair(id: &str) -> (Value, Value) {
    let item = json!({"id":id,"type":"dynamicToolCall","status":"inProgress",
        "tool":TOOL,"arguments":{"task":"Read the manifest"}});
    let request = json!({"method":"item/tool/call","id":9,"params":{
        "callId":id,"threadId":"t","turnId":"x","tool":TOOL,"arguments":item["arguments"]
    }});
    (item, request)
}

#[test]
fn explorer_checks_announcement_owner_duplicates_and_call_limit() {
    let mut calls = Calls::default();
    let (item, request) = pair("one");
    assert!(calls.admit(&request, "t", "x").is_none());
    calls.observe("item/started", &item);
    assert!(calls.admit(&request, "other", "x").is_none());
    assert!(calls.admit(&request, "t", "other").is_none());
    let mut injected = request.clone();
    injected["params"]["arguments"]["model"] = json!("foreign");
    assert!(calls.admit(&injected, "t", "x").is_none());
    assert!(calls.admit(&request, "t", "x").is_some());
    calls.observe("item/started", &item);
    assert!(calls.admit(&request, "t", "x").is_none());
    for id in 1..=MAX_CALLS {
        let (item, request) = pair(&id.to_string());
        calls.observe("item/started", &item);
        assert_eq!(calls.admit(&request, "t", "x").is_some(), id < MAX_CALLS);
    }
}

#[test]
fn only_successful_scoped_child_text_is_returned() {
    let mut output = Output::default();
    let event = |t: &str, kind: &str| json!({"method":"item/completed","params":{"threadId":t,"turnId":"x","item":{"id":"a","type":kind,"text":"result"}}});
    output
        .read(&event("other", "agentMessage"), "t", "x")
        .unwrap();
    output.read(&event("t", "reasoning"), "t", "x").unwrap();
    assert!(output.text.is_empty());
    output.read(&event("t", "agentMessage"), "t", "x").unwrap();
    assert_eq!(output.text, "result");
    assert!(output.read(&json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"x","status":"failed"}}}),"t","x").is_err());
}

#[tokio::test]
async fn hydrogen_jobs_overlap_and_cancel_without_parent_history() {
    let mut calls = Calls::default();
    let workspace = tempfile::tempdir().unwrap();
    let model = "gemini-4-hydrogen-high";
    let profile = ExplorerProfile::Antigravity(model.into());
    let host = Host {
        bundle: PathBuf::new(),
        data: PathBuf::new(),
        profile: Some(profile),
        named: Default::default(),
        registry: Default::default(),
        limit: MAX_CALLS,
    };
    let parent = TextTurn {
        mode: crate::ChatMode::FullAccess,
        workspace: workspace.path().into(),
        thread: Some("parent".into()),
        model: "codex".into(),
        effort: Some("high".into()),
        text: "private".into(),
        context: Some("private".into()),
    };
    let barrier = Arc::new(tokio::sync::Barrier::new(3));
    for n in 1..=2 {
        let (item, mut request) = pair(&n.to_string());
        request["id"] = json!(n);
        calls.observe("item/started", &item);
        let gate = barrier.clone();
        let event = calls.start_with(
            &host,
            &parent,
            &request,
            ("t", "x"),
            move |req, _stop| async move {
                assert_eq!(req.mode, crate::ChatMode::Plan);
                assert!(req.thread.is_none() && req.context.is_none() && req.effort.is_none());
                assert_eq!(req.model, model);
                assert_eq!(req.text, "Read the manifest");
                gate.wait().await;
                if n == 2 {
                    std::future::pending::<()>().await;
                }
                Ok("done".into())
            },
        );
        assert!(
            matches!(event,Some(Admission::Started(TextEvent::Exploring{model,..})) if model.contains("hydrogen"))
        );
    }
    timeout(Duration::from_secs(3), barrier.wait())
        .await
        .unwrap();
    let (key, reply) = calls.jobs.join_next().await.unwrap().unwrap();
    assert_eq!(key, "1");
    assert_eq!(reply["id"], 1);
    assert_eq!(reply["result"]["success"], true);
    assert!(
        reply["result"]["contentItems"][0]["text"]
            .as_str()
            .unwrap()
            .contains(model)
    );
    calls.jobs.abort_all();
    assert!(
        calls
            .jobs
            .join_next()
            .await
            .unwrap()
            .unwrap_err()
            .is_cancelled()
    );
}

#[tokio::test]
async fn codex_explorers_require_individual_approval_and_never_inherit() {
    let mut calls = Calls::default();
    let mut host = Host::new(Path::new(""), Path::new(""));
    let parent = TextTurn {
        mode: crate::ChatMode::FullAccess,
        workspace: PathBuf::new(),
        thread: None,
        model: "expensive".into(),
        effort: Some("high".into()),
        text: String::new(),
        context: None,
    };
    let (item, request) = pair("missing");
    calls.observe("item/started", &item);
    assert!(calls.start(&host, &parent, &request, "t", "x").is_none());
    assert!(calls.jobs.is_empty() && calls.approvals.is_empty());
    host.profile = Some(ExplorerProfile::Codex {
        model: "light".into(),
        effort: "low".into(),
    });
    for key in ["a", "b", "c"] {
        let (item, request) = pair(key);
        calls.observe("item/started", &item);
        assert!(matches!(
            calls.start(&host, &parent, &request, "t", "x"),
            Some(Admission::AwaitingApproval)
        ));
    }
    assert!(calls.jobs.is_empty());
    let first = calls.approvals.pop_front().unwrap();
    assert!(first.summary().contains("light"));
    assert!(first.summary().contains("Read the manifest"));
    assert_eq!(first.denied()["result"]["success"], false);
    assert_eq!(calls.approvals.len(), 2);
    assert!(calls.jobs.is_empty());
    drop(calls);
}

#[test]
fn permission_failure_does_not_blame_quota_or_expose_arguments() {
    let (_, response) = finished(
        "call".into(),
        json!(1),
        "Antigravity".into(),
        Err(Error::other(crate::agy::PermissionBlocked("shell command"))),
    );
    let message = response["result"]["contentItems"][0]["text"]
        .as_str()
        .unwrap();
    assert!(message.contains("permission was denied"));
    assert!(!message.contains("quota"));
}

#[tokio::test]
#[ignore = "one paid Hydrogen Low query in an explicitly selected indexed workspace"]
async fn live_hydrogen_graph_query() {
    let Some(path) = std::env::var_os("GODEX_LIVE_GRAPH_WORKSPACE") else {
        return;
    };
    if !std::env::args().any(|arg| arg == "--exact") {
        return;
    }
    let workspace = PathBuf::from(path);
    assert!(workspace.join(".codegraph/codegraph.db").is_file());
    let (_tx, stop) = tokio::sync::oneshot::channel();
    let result=timeout(Duration::from_secs(60),turn::delegate::explore(TextTurn{
        mode:crate::ChatMode::Plan,workspace,thread:None,context:None,effort:None,
        model:"gemini-4-hydrogen-low".into(),
        text:"Use exactly one MCP codegraph_explore query for renderer. Use no other tools. Report one source filename from the result, or FAILED if blocked. No retries.".into(),
    },stop)).await.unwrap().unwrap();
    println!("Explorer result: {result}");
    assert!(!result.is_empty() && !result.contains("FAILED"));
}

#[tokio::test]
async fn named_review_is_exact_isolated_and_never_uses_default() {
    let mut host = Host::new(Path::new(""), Path::new(""));
    host.profile = Some(ExplorerProfile::Antigravity("gemini-4-hydrogen-low".into()));
    host.named.insert(
        "Neon-Review".into(),
        NamedProfile {
            route: ExplorerProfile::Antigravity("gemini-4-neon-high".into()),
            prompt: "Review only".into(),
            description: "Reviewer".into(),
        },
    );
    let parent = TextTurn {
        mode: crate::ChatMode::FullAccess,
        workspace: PathBuf::new(),
        thread: Some("private".into()),
        model: "parent".into(),
        effort: None,
        text: "private".into(),
        context: None,
    };
    assert!(!host.catalog().to_string().contains("Review only"));
    for (tool, args, expected) in [
        (
            "SpawnSubagent",
            json!({"name":"Neon-Review","task":"Check"}),
            true,
        ),
        (TOOL, json!({"task":"@profile:Neon-Review\nCheck"}), true),
        (
            "SpawnSubagent",
            json!({"name":"missing","task":"Check"}),
            false,
        ),
        (TOOL, json!({"task":"@profile:missing\nCheck"}), false),
        (
            "SpawnSubagent",
            json!({"name":"Neon-Review","task":"Check","model":"parent"}),
            false,
        ),
    ] {
        let mut calls = Calls::default();
        let (mut item, mut request) = pair("one");
        for obj in [&mut item, &mut request["params"]] {
            obj["tool"] = json!(tool);
            obj["arguments"] = args.clone();
        }
        calls.observe("item/started", &item);
        let result = calls.start_with(&host, &parent, &request, ("t", "x"), |req, _| async move {
            assert_eq!(req.model, "gemini-4-neon-high");
            assert!(req.text.contains("Review only") && req.text.ends_with("Check"));
            assert!(req.context.is_none() && req.thread.is_none());
            Ok("done".into())
        });
        if expected {
            assert!(
                matches!(result,Some(Admission::Started(TextEvent::Exploring{named:true,model,task,..})) if model.contains("Neon-Review") && model.contains("neon-high") && task=="Check")
            );
            calls.jobs.join_next().await.unwrap().unwrap();
        } else {
            assert!(result.is_none() && calls.jobs.is_empty() && calls.approvals.is_empty());
        }
    }
}

#[tokio::test]
async fn named_worker_handle_restores_only_the_same_parent_and_profile() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::new(dir.path(), dir.path());
    let route = ExplorerProfile::Antigravity("neon-high".into());
    host.named.insert(
        "Neon".into(),
        NamedProfile {
            route: route.clone(),
            prompt: "Review".into(),
            description: String::new(),
        },
    );
    let mut req = TextTurn {
        mode: crate::ChatMode::Plan,
        workspace: dir.path().into(),
        model: "main".into(),
        thread: Some("parent".into()),
        effort: None,
        context: None,
        text: "parent".into(),
    };
    let mut calls = Calls::default();
    let (mut item, mut request) = pair("one");
    for obj in [&mut item, &mut request["params"]] {
        obj["tool"] = json!("SpawnSubagent");
        obj["arguments"] = json!({"name":"Neon","task":"Check"});
    }
    calls.observe("item/started", &item);
    calls
        .start_with(&host, &req, &request, ("t", "x"), |req, _| async move {
            assert!(req.thread.is_none());
            progress::session("agy-session");
            progress::activity("codegraph_node");
            Ok("findings".into())
        })
        .unwrap();
    let (_, reply) = calls.jobs.join_next().await.unwrap().unwrap();
    let text = reply["result"]["contentItems"][0]["text"].as_str().unwrap();
    assert!(!text.contains("agy-session"));
    let handle = text
        .lines()
        .find_map(|s| s.strip_prefix("Agent ID: "))
        .unwrap();
    assert!(
        matches!(calls.progress.rx.try_recv(),Ok(TextEvent::WorkerProgress{key,..}) if key=="one")
    );
    let (mut item, mut request) = pair("two");
    for obj in [&mut item, &mut request["params"]] {
        obj["tool"] = json!("SendMessage");
        obj["arguments"] = json!({"agent_id":handle,"message":"Again"});
    }
    for (parent, changed, ok) in [
        ("other", false, false),
        ("t", true, false),
        ("t", false, true),
    ] {
        req.thread = Some(parent.into());
        request["params"]["threadId"] = json!(parent);
        host.load_workers(parent, dir.path()).await;
        host.named.get_mut("Neon").unwrap().route = if changed {
            ExplorerProfile::Antigravity("wrong".into())
        } else {
            route.clone()
        };
        let mut calls = Calls::default();
        calls.observe("item/started", &item);
        let event = calls.start_with(&host, &req, &request, (parent, "x"), |req, _| async move {
            assert_eq!(req.thread.as_deref(), Some("agy-session"));
            assert!(req.text.ends_with("Again"));
            progress::session("agy-session");
            Ok("continued".into())
        });
        assert_eq!(event.is_some(), ok);
        if ok {
            assert!(calls.jobs.join_next().await.unwrap().unwrap().1["result"]["success"] == true);
        }
    }

    for (tool, args) in [
        (TOOL, json!({"task":format!("@resume:{handle}\nMore")})),
        (
            "SpawnSubagent",
            json!({"name":"Neon","task":format!("@resume:{handle}\nMore")}),
        ),
    ] {
        let (mut item, mut request) = pair("three");
        for obj in [&mut item, &mut request["params"]] {
            obj["tool"] = json!(tool);
            obj["arguments"] = args.clone();
        }
        let mut calls = Calls::default();
        calls.observe("item/started", &item);
        calls
            .start_with(&host, &req, &request, ("t", "x"), |req, _| async move {
                assert_eq!(req.thread.as_deref(), Some("agy-session"));
                assert!(req.text.ends_with("More"));
                progress::session("agy-session");
                Ok("continued".into())
            })
            .unwrap();
        assert!(host.previous(handle, "t", dir.path()).is_none());
        let reply = calls.jobs.join_next().await.unwrap().unwrap();
        assert!(reply.1.to_string().contains(handle));
    }
}

#[tokio::test]
async fn steering_targets_live_job_and_rebinds_only_its_tool_response() {
    let mut calls = Calls::default();
    let mut rx = calls.live.register("one", "agent_123", "Neon", json!(7));
    let released = calls.live.release();
    assert_eq!(released[0]["id"], 7);
    assert!(released[0].to_string().contains("agent_123"));
    let (mut item, mut req) = pair("follow");
    for o in [&mut item, &mut req["params"]] {
        o["tool"] = json!("SendMessage");
        o["arguments"] = json!({"agent_id":"agent_123","message":"Use CodeGraph"});
    }
    calls.observe("item/started", &item);
    assert!(calls.steer(&req, "wrong", "x").is_none());
    assert!(calls.steer(&req, "t", "x").unwrap().is_none());
    assert_eq!(rx.try_recv().unwrap(), "Use CodeGraph");
    assert!(rx.try_recv().is_err());
    let done = calls
        .live
        .finish("one", reply(json!(7), true, "finished".into()))
        .unwrap();
    assert_eq!(done["id"], 9);
    assert_eq!(done["result"]["success"], false);
}
