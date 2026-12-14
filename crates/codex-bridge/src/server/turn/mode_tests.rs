use super::*;

#[tokio::test]
async fn plan_turn_submits_only_the_matching_question_answer_and_rejects_escalation() {
    let temp = tempfile::tempdir().unwrap();
    let mut req = submission(temp.path());
    req.mode = ChatMode::Plan;
    let mut messages = replies(temp.path());
    messages.extend([
        json!({"method":"item/tool/requestUserInput","id":13,"params":{
            "threadId":"t","turnId":"x","itemId":"i","isBlocking":true,
            "questions":[{"id":"lang","header":"Language","question":"Which language?","options":null}]}}),
        json!({"id":14,"method":"item/permissions/requestApproval","params":{"threadId":"t","turnId":"x"}}),
        completed("completed")
    ]);
    let (mut connection, _writer) = fixture(&messages).await;
    let (_tx, stop) = oneshot::channel();
    let mut closed = false;
    let answer = json!({"answers":{"lang":{"answers":["Rust"]}}});
    connection
        .text_turn(
            req,
            |event| match event {
                TextEvent::Question(q) => q.reply.send(answer.clone()).unwrap(),
                TextEvent::QuestionClosed => closed = true,
                _ => {}
            },
            stop,
        )
        .await
        .unwrap();
    assert!(closed);
    let requests = sent(&connection.input);
    assert_eq!(requests[6], json!({"id":13,"result":answer}));
    assert_eq!(requests[7]["id"], 14);
    assert!(requests[7].get("error").is_some());
}

fn workspace_sandbox() -> Value {
    json!({
        "type":"workspaceWrite","networkAccess":false,"writableRoots":[],
        "excludeTmpdirEnvVar":true,"excludeSlashTmp":true
    })
}

#[tokio::test]
async fn ask_routes_command_and_file_decisions_to_the_original_requests() {
    let temp = tempfile::tempdir().unwrap();
    let mut req = submission(temp.path());
    req.mode = ChatMode::Ask;
    let mut messages = replies(temp.path());
    let reply = &mut messages[2]["result"];
    reply["sandbox"] = workspace_sandbox();
    reply["runtimeWorkspaceRoots"] = json!([dunce::simplified(temp.path())]);
    reply["approvalPolicy"] = json!("on-request");
    messages.extend([
        json!({"method":"item/commandExecution/requestApproval","id":13,"params":{
            "threadId":"t","turnId":"x","itemId":"i","command":"cargo check","cwd":"ws",
            "availableDecisions":["accept","decline"]}}),
        json!({"method":"item/fileChange/requestApproval","id":"file","params":{
            "threadId":"t","turnId":"x","itemId":"j","grantRoot":"outside"}}),
        completed("completed"),
    ]);
    let (mut connection, _writer) = fixture(&messages).await;
    let (_tx, stop) = oneshot::channel();
    let mut prompts = Vec::new();
    connection
        .text_turn(
            req,
            |event| {
                if let TextEvent::Question(q) = event {
                    prompts.push(q.approval.unwrap());
                    let decision = if prompts.len() == 1 {
                        "accept"
                    } else {
                        "decline"
                    };
                    q.reply.send(json!({"decision":decision})).unwrap();
                }
            },
            stop,
        )
        .await
        .unwrap();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[0].contains("cargo check"));
    assert!(prompts[1].contains("outside"));
    let requests = sent(&connection.input);
    assert_eq!(requests[6], json!({"id":13,"result":{"decision":"accept"}}));
    assert_eq!(
        requests[7],
        json!({"id":"file","result":{"decision":"decline"}})
    );
}

#[tokio::test]
async fn desktop_profiles_set_and_verify_reviewer_on_start_and_resume() {
    let temp = tempfile::tempdir().unwrap();
    for (mode, policy, reviewer, sandbox) in [
        (ChatMode::Ask, "on-request", "user", "workspace-write"),
        (
            ChatMode::AutoReview,
            "on-request",
            "auto_review",
            "workspace-write",
        ),
        (ChatMode::FullAccess, "never", "user", "danger-full-access"),
    ] {
        for resume in [false, true] {
            for wrong_reviewer in [false, true] {
                let mut req = submission(temp.path());
                req.mode = mode;
                let mut messages = replies(temp.path());
                let reply = &mut messages[2]["result"];
                reply["approvalPolicy"] = json!(policy);
                reply["approvalsReviewer"] = if wrong_reviewer {
                    json!(if reviewer == "user" {
                        "auto_review"
                    } else {
                        "user"
                    })
                } else {
                    json!(reviewer)
                };
                reply["runtimeWorkspaceRoots"] = json!([dunce::simplified(temp.path())]);
                reply["sandbox"] = if mode == ChatMode::FullAccess {
                    json!({"type":"dangerFullAccess"})
                } else {
                    workspace_sandbox()
                };
                if resume {
                    req.thread = Some("t".into());
                    add_history_check(&mut messages, temp.path());
                }
                messages.push(completed("completed"));
                let (mut connection, _writer) = fixture(&messages).await;
                let (_tx, stop) = oneshot::channel();
                let result = connection.text_turn(req, |_| {}, stop).await;
                assert_eq!(result.is_err(), wrong_reviewer, "{mode:?} {result:?}");
                let sent = sent(&connection.input);
                let params = &sent[4 + usize::from(resume)]["params"];
                assert_eq!(params["approvalPolicy"], policy);
                assert_eq!(params["approvalsReviewer"], reviewer);
                assert_eq!(
                    params["config"]["features"]["guardian_approval"],
                    mode == ChatMode::AutoReview
                );
                assert_eq!(params["sandbox"], sandbox);
                assert_eq!(
                    sent.iter().any(|r| r["method"] == "turn/start"),
                    !wrong_reviewer
                );
            }
        }
    }
}

#[tokio::test]
async fn resumed_turn_always_replaces_mode_preserving_the_selected_effort() {
    let temp = tempfile::tempdir().unwrap();
    let roots = json!([dunce::simplified(temp.path())]);
    for mode in [ChatMode::Plan, ChatMode::Workspace, ChatMode::Regular] {
        let mut req = submission(temp.path());
        req.mode = mode;
        req.thread = Some("t".into());
        let mut messages = replies(temp.path());
        if mode == ChatMode::Workspace {
            messages[2]["result"]["sandbox"] = workspace_sandbox();
            messages[2]["result"]["runtimeWorkspaceRoots"] = roots.clone();
        }
        add_history_check(&mut messages, temp.path());
        messages.push(completed("completed"));
        let (mut connection, _writer) = fixture(&messages).await;
        let (_tx, stop) = oneshot::channel();
        connection.text_turn(req, |_| {}, stop).await.unwrap();
        let sent = sent(&connection.input);
        let resume = &sent[5]["params"];
        assert_eq!(resume["approvalPolicy"], "never");
        if mode == ChatMode::Workspace {
            assert_eq!(resume["sandbox"], "workspace-write");
            assert_eq!(resume["runtimeWorkspaceRoots"], roots);
            assert_eq!(
                resume["config"]["sandbox_workspace_write"],
                json!({
                    "network_access":false,"writable_roots":[],
                    "exclude_tmpdir_env_var":true,"exclude_slash_tmp":true
                })
            );
        } else {
            assert_eq!(resume["sandbox"], "read-only");
        }
        #[cfg(windows)]
        assert_eq!(resume["config"]["windows"]["sandbox"], "unelevated");
        assert_eq!(
            sent[6]["params"]["collaborationMode"],
            json!({
                "mode": if mode == ChatMode::Plan { "plan" } else { "default" },
                "settings":{"model":"model","reasoning_effort":"high","developer_instructions":null}
            })
        );
    }
}

#[tokio::test]
async fn resuming_with_the_previous_sandbox_never_submits_the_next_prompt() {
    let temp = tempfile::tempdir().unwrap();
    for mode in [ChatMode::Plan, ChatMode::Workspace, ChatMode::Regular] {
        let mut req = submission(temp.path());
        req.mode = mode;
        req.thread = Some("t".into());
        let mut messages = replies(temp.path());
        if mode != ChatMode::Workspace {
            messages[2]["result"]["sandbox"] = workspace_sandbox();
        }
        messages[2]["result"]["runtimeWorkspaceRoots"] = json!([dunce::simplified(temp.path())]);
        add_history_check(&mut messages, temp.path());
        messages.push(completed("completed"));
        let (mut connection, _writer) = fixture(&messages).await;
        let (_tx, stop) = oneshot::channel();
        assert!(
            connection
                .text_turn(req, |_| panic!("{mode:?}"), stop)
                .await
                .is_err()
        );
        assert_eq!(
            sent(&connection.input).last().unwrap()["method"],
            "thread/resume"
        );
    }
}

#[tokio::test]
async fn workspace_rejects_downgrade_and_extra_access_before_turn_start() {
    let temp = tempfile::tempdir().unwrap();
    for (field, invalid) in [
        ("/sandbox/type", json!("readOnly")),
        ("/sandbox/type", json!("dangerFullAccess")),
        ("/sandbox/networkAccess", json!(true)),
        ("/sandbox/writableRoots", json!(["other"])),
        ("/sandbox/excludeTmpdirEnvVar", json!(false)),
        ("/sandbox/excludeSlashTmp", json!(false)),
        (
            "/runtimeWorkspaceRoots",
            json!([dunce::simplified(temp.path()), "other"]),
        ),
        ("/approvalPolicy", json!("on-request")),
    ] {
        let mut messages = replies(temp.path());
        let result = &mut messages[2]["result"];
        result["sandbox"] = workspace_sandbox();
        result["runtimeWorkspaceRoots"] = json!([dunce::simplified(temp.path())]);
        *result.pointer_mut(field).unwrap() = invalid;
        messages.push(completed("completed"));
        let (mut connection, _writer) = fixture(&messages).await;
        let mut req = submission(temp.path());
        req.mode = ChatMode::Workspace;
        let (_tx, stop) = oneshot::channel();
        assert!(
            connection
                .text_turn(req, |_| panic!("{field}"), stop)
                .await
                .is_err()
        );
        assert_eq!(sent(&connection.input).len(), 5, "{field}");
    }
}

#[tokio::test]
async fn proposed_plan_stream_and_final_only_plan_are_distinct_from_task_updates() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    messages.insert(
        3,
        json!({"method":"item/plan/delta","params":{
            "threadId":"t","turnId":"x","itemId":"p","delta":"First"
        }}),
    );
    messages.extend([
        json!({"method":"item/plan/delta","params":{"threadId":"t","turnId":"old","itemId":"p","delta":"old"}}),
        json!({"method":"item/plan/delta","params":{"threadId":"t","turnId":"x","itemId":"p","delta":" step"}}),
        json!({"method":"item/completed","params":{"threadId":"t","turnId":"x","item":{"type":"plan","id":"p","text":"First step"}}}),
        json!({"method":"turn/plan/updated","params":{"threadId":"t","turnId":"x","plan":[{"step":"check","status":"completed"}]}}),
        json!({"method":"item/completed","params":{"threadId":"t","turnId":"x","item":{"type":"plan","id":"q","text":"Second"}}}),
        completed("completed")
    ]);
    let (mut connection, _writer) = fixture(&messages).await;
    let mut req = submission(temp.path());
    req.mode = ChatMode::Plan;
    let (_tx, stop) = oneshot::channel();
    let mut events = Vec::new();
    connection
        .text_turn(req, |ev| events.push(ev), stop)
        .await
        .unwrap();
    assert!(matches!(events.as_slice(), [
        TextEvent::Started(_), TextEvent::Proposal { text:first, complete:false, .. },
        TextEvent::Proposal { text:second, complete:false, .. },
        TextEvent::Proposal { text:full, complete:true, .. },
        TextEvent::Plan(tasks), TextEvent::Proposal { text:last, complete:true, .. }
    ] if first=="First" && second==" step" && full=="First step" && tasks[0].step=="check" && last=="Second"));
    let sent = sent(&connection.input);
    assert_eq!(sent[4]["params"]["sandbox"], "read-only");
    assert_eq!(sent[5]["params"]["collaborationMode"]["mode"], "plan");
}

#[tokio::test]
async fn explorer_approval_controls_each_start_even_in_parallel() {
    use crate::ExplorerProfile;
    let temp = tempfile::tempdir().unwrap();
    for action in ["decline", "drop", "accept", "stop", "disabled"] {
        let mut messages = replies(temp.path());
        let mut req = submission(temp.path());
        if action == "disabled" {
            add_history_check(&mut messages, temp.path());
            req.thread = Some("t".into());
        }
        for id in 10..13 {
            let key = format!("explorer-{id}");
            let task = json!({"task":format!("Read file {id}")});
            messages.extend([
                json!({"method":"item/started","params":{"threadId":"t","turnId":"x","item":{
                    "id":key,"type":"dynamicToolCall","status":"inProgress",
                    "tool":"godex_explorer","arguments":task
                }}}),
                json!({"method":"item/tool/call","id":id,"params":{
                    "threadId":"t","turnId":"x","callId":key,"tool":"godex_explorer","arguments":task
                }}),
            ]);
        }
        if action == "stop" {
            messages.extend([json!({"id":6,"result":{}}), completed("interrupted")]);
        } else {
            messages.push(completed("completed"));
        }
        let (mut connection, _writer) = fixture(&messages).await;
        // 空目录没有服务端程序，即使批准也不会访问真实模型。
        let mut host = explorer::Host::new(temp.path(), temp.path());
        if action != "disabled" {
            host.profile = Some(ExplorerProfile::Codex {
                model: "light".into(),
                effort: "low".into(),
            });
        }
        connection.explorer = Some(host);
        let (tx, stop) = oneshot::channel();
        let mut tx = Some(tx);
        let mut prompts = 0;
        let mut starts = Vec::new();
        connection
            .text_turn(
                req,
                |event| match event {
                    TextEvent::Question(q) => {
                        let summary = q.approval.unwrap();
                        assert!(
                            summary.contains("light")
                                && summary.contains(&format!("Read file {}", 10 + prompts))
                        );
                        prompts += 1;
                        match action {
                            "stop" => tx.take().unwrap().send(()).unwrap(),
                            "drop" => (),
                            "accept" if prompts == 2 => {
                                q.reply.send(json!({"decision":"accept"})).unwrap()
                            }
                            _ => q.reply.send(json!({"decision":"decline"})).unwrap(),
                        }
                    }
                    TextEvent::Exploring { key, .. } => starts.push(key),
                    _ => (),
                },
                stop,
            )
            .await
            .unwrap();
        assert_eq!(
            prompts,
            match action {
                "disabled" => 0,
                "stop" => 1,
                _ => 3,
            }
        );
        if action == "accept" {
            assert_eq!(starts, ["explorer-11"]);
        } else {
            assert!(starts.is_empty());
        }
        if matches!(action, "decline" | "drop" | "disabled") {
            assert_eq!(
                sent(&connection.input)
                    .iter()
                    .filter(|v| v["result"]["success"] == false)
                    .count(),
                3
            );
        }
    }
}

#[tokio::test]
async fn async_questions_preserve_text_and_emit_once_for_current_turn() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    let event = json!({"method":"item/completed","params":{"threadId":"t","turnId":"x",
        "item":{"type":"agentMessage","id":"a","text":"Pick one","delivery":"async",
        "questions":[{"title":"Which?","options":["A","B"]},{"title":"Why?","options":null}]}}});
    let mut stale = event.clone();
    stale["params"]["turnId"] = json!("old");
    let mut plain = event.clone();
    plain["params"]["item"]["id"] = json!("b");
    plain["params"]["item"]["questions"] = json!(null);
    plain["params"]["item"]["delivery"] = json!(null);
    let delta = json!({"method":"item/agentMessage/delta","params":{"threadId":"t","turnId":"x","itemId":"a","delta":"Pick one"}});
    messages.extend([
        stale,
        delta,
        event.clone(),
        event,
        plain,
        completed("completed"),
    ]);
    let (mut connection, _writer) = fixture(&messages).await;
    let (_tx, stop) = oneshot::channel();
    let mut cards = 0;
    let mut texts = 0;
    connection
        .text_turn(
            submission(temp.path()),
            |event| match event {
                TextEvent::AsyncQuestions { questions, .. } => {
                    cards += 1;
                    assert_eq!(questions[0].options.as_ref().unwrap(), &["A", "B"]);
                    assert_eq!(questions[1].title, "Why?");
                }
                TextEvent::Delta(text) if text == "Pick one" => texts += 1,
                _ => {}
            },
            stop,
        )
        .await
        .unwrap();
    assert_eq!((cards, texts), (1, 2));
}

#[tokio::test]
async fn overlapping_requests_keep_ids_and_remove_remote_resolutions() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    let ask = |id| {
        json!({"method":"item/tool/requestUserInput","id":id,"params":{
        "threadId":"t","turnId":"x","itemId":"i",
        "questions":[{"id":"lang","header":"Language","question":"Which?"}]}})
    };
    let update = json!({"method":"item/completed","params":{"threadId":"t","turnId":"x",
        "item":{"type":"agentMessage","id":"u","text":"Blocker","delivery":"async"}}});
    messages.extend([
        ask(20),
        ask(21),
        ask(21),
        ask(22),
        json!({"method":"serverRequest/resolved","params":{"threadId":"t","requestId":21}}),
        update.clone(),
        update,
        completed("completed"),
    ]);
    let (mut connection, _writer) = fixture(&messages).await;
    let (_tx, stop) = oneshot::channel();
    let mut first = None;
    let mut alerts = 0;
    connection
        .text_turn(
            submission(temp.path()),
            |e| match e {
                TextEvent::Question(q) if alerts == 0 => first = Some(q.reply),
                TextEvent::Question(q) => q.reply.send(json!({"answers":{}})).unwrap(),
                TextEvent::Attention => {
                    alerts += 1;
                    first.take().unwrap().send(json!({"answers":{}})).unwrap();
                }
                _ => {}
            },
            stop,
        )
        .await
        .unwrap();
    assert_eq!(alerts, 1);
    let replies = sent(&connection.input);
    assert_eq!(
        replies[6..]
            .iter()
            .map(|m| m["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [20, 22]
    );
    assert!(replies[6..].iter().all(|m| m.get("result").is_some()));
}
