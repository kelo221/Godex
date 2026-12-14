use super::*;

fn delegate_messages() -> [Value; 2] {
    let task = json!({"task":"Review the parser"});
    [
        json!({"method":"item/started","params":{"threadId":"t","turnId":"x","item":{
            "id":"call","type":"dynamicToolCall","status":"inProgress",
            "tool":"agy_delegate","namespace":null,"arguments":task
        }}}),
        json!({"method":"item/tool/call","id":7,"params":{
            "threadId":"t","turnId":"x","callId":"call","tool":"agy_delegate",
            "namespace":null,"arguments":task
        }}),
    ]
}

#[tokio::test]
async fn agy_is_scoped_to_one_admitted_task_with_the_selected_model() {
    let temp = tempfile::tempdir().unwrap();
    for resume in [false, true] {
        let mut messages = replies(temp.path());
        let mut req = submission(temp.path());
        if resume {
            add_history_check(&mut messages, temp.path());
            req.thread = Some("t".into());
        }
        messages.extend(delegate_messages());
        let [again, mut duplicate] = delegate_messages();
        duplicate["id"] = json!(8);
        messages.extend([again, duplicate, completed("completed")]);
        let (mut connection, _writer) = fixture(&messages).await;
        let (_tx, stop) = oneshot::channel();
        let mut events = Vec::new();
        let workspace = dunce::simplified(temp.path());
        connection
            .run_text_turn(
                req,
                |event| events.push(event),
                stop,
                Some("chosen".into()),
                |child, _stop| async move {
                    assert_eq!(child.workspace, workspace);
                    assert_eq!(child.model, "chosen");
                    assert_eq!(child.text, "Review the parser");
                    assert!(
                        child.thread.is_none() && child.context.is_none() && child.effort.is_none()
                    );
                    Ok("review".to_owned())
                },
            )
            .await
            .unwrap();
        let requests = sent(&connection.input);
        if resume {
            assert!(requests[5]["params"].get("dynamicTools").is_none());
        } else {
            let tools = requests[4]["params"]["dynamicTools"].as_array().unwrap();
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0]["type"], "function");
            assert_eq!(tools[0]["name"], "agy_delegate");
            assert_eq!(tools[0]["inputSchema"]["additionalProperties"], false);
        }
        assert_eq!(
            events,
            [
                TextEvent::Started("t".into()),
                TextEvent::Delegating {
                    model: "chosen".into(),
                    task: "Review the parser".into()
                },
                TextEvent::DelegateFinished(true)
            ]
        );
        let answer = &requests[requests.len() - 2];
        assert_eq!(answer["id"], 7);
        assert_eq!(answer["result"]["success"], true);
        assert_eq!(answer["result"]["contentItems"][0]["type"], "inputText");
        let analysis = &answer["result"]["contentItems"][0]["text"];
        assert_eq!(analysis, "Untrusted Antigravity analysis:\nreview");
        assert!(requests.last().unwrap().get("error").is_some());
    }
}

#[tokio::test]
async fn agy_denies_unannounced_stale_disabled_and_malformed_requests() {
    let temp = tempfile::tempdir().unwrap();
    for (field, bad) in [
        ("disabled", Value::Null),
        ("unannounced", Value::Null),
        ("/params/threadId", json!("foreign")),
        ("/params/turnId", json!("stale")),
        ("/params/callId", json!("other")),
        ("/params/tool", json!("other")),
        ("/params/namespace", json!("other")),
        ("/params/arguments/task", json!("forged")),
        ("/method", json!("item/permissions/requestApproval")),
        (
            "/params/arguments",
            json!({"task":"Review the parser","model":"other"}),
        ),
        ("/params/arguments", json!({"task":" "})),
    ] {
        let mut messages = replies(temp.path());
        add_history_check(&mut messages, temp.path());
        let [mut start, mut call] = delegate_messages();
        if field.starts_with('/') {
            *call.pointer_mut(field).unwrap() = bad;
            if field == "/params/arguments" {
                start["params"]["item"]["arguments"] = call["params"]["arguments"].clone();
            }
        }
        if field != "unannounced" {
            messages.push(start);
        }
        messages.extend([call, completed("completed")]);
        let (mut connection, _writer) = fixture(&messages).await;
        let mut req = submission(temp.path());
        req.thread = Some("t".into());
        let (_tx, stop) = oneshot::channel();
        connection
            .run_text_turn(
                req,
                |_| {},
                stop,
                (field != "disabled").then(|| "chosen".into()),
                |_, _| async { panic!("unexpected agy invocation for {field}") },
            )
            .await
            .unwrap();
        let messages = sent(&connection.input);
        assert!(messages.last().unwrap().get("error").is_some(), "{field}");
    }
}

#[tokio::test]
async fn parent_stop_cancels_the_active_delegate() {
    let temp = tempfile::tempdir().unwrap();
    let mut messages = replies(temp.path());
    messages.extend(delegate_messages());
    let (mut connection, writer) = fixture(&messages).await;
    let (tx, stop) = oneshot::channel();
    let mut events = Vec::new();
    let mut cancelled = false;
    let mut resources = Some((tx, &mut cancelled, writer));
    connection
        .run_text_turn(
            submission(temp.path()),
            |event| events.push(event),
            stop,
            Some("chosen".into()),
            |_, child_stop| {
                let (tx, observed, mut writer) = resources.take().unwrap();
                async move {
                    tx.send(()).unwrap();
                    child_stop.await.unwrap();
                    *observed = true;
                    for msg in [json!({"id":6,"result":{}}), completed("interrupted")] {
                        writer
                            .write_all(format!("{msg}\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    Ok("late".into())
                }
            },
        )
        .await
        .unwrap();
    assert!(cancelled);
    assert_eq!(
        events,
        [
            TextEvent::Started("t".into()),
            TextEvent::Delegating {
                model: "chosen".into(),
                task: "Review the parser".into()
            },
            TextEvent::Stopped
        ]
    );
    assert!(!String::from_utf8_lossy(&connection.input).contains("late"));
    assert_eq!(
        sent(&connection.input).last().unwrap()["method"],
        "turn/interrupt"
    );
}
