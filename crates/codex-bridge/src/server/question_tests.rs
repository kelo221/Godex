use super::super::questions::Waiting;
use super::*;
use crate::TextEvent;

#[tokio::test]
async fn approvals_are_one_shot_scoped_and_never_grant_a_session() {
    for (method, params) in [
        (
            "item/commandExecution/requestApproval",
            json!({"command":"cargo check","cwd":"project","availableDecisions":["accept","decline"]}),
        ),
        (
            "item/fileChange/requestApproval",
            json!({"grantRoot":"dir","reason":"Update documentation"}),
        ),
    ] {
        let mut message = prompt();
        message["method"] = json!(method);
        message["params"]
            .as_object_mut()
            .unwrap()
            .extend(params.as_object().unwrap().clone());
        assert!(Waiting::approval(&message, "t", "wrong", None).is_none());
        let (mut pending, question) = Waiting::approval(&message, "t", "x", None).unwrap();
        assert!(question.approval.is_some());
        question.reply.send(json!({"decision":"accept"})).unwrap();
        assert_eq!(pending.response().await["result"]["decision"], "accept");
        let (mut pending, question) = Waiting::approval(&message, "t", "x", None).unwrap();
        drop(question);
        assert_eq!(pending.response().await["result"]["decision"], "decline");
        let (mut pending, question) = Waiting::approval(&message, "t", "x", None).unwrap();
        question
            .reply
            .send(json!({"decision":"acceptForSession"}))
            .unwrap();
        assert_eq!(pending.response().await["result"]["decision"], "decline");
    }
}

fn prompt() -> Value {
    json!({"method":"item/tool/requestUserInput","id":9,"params":{
       "threadId":"t","turnId":"x","itemId":"i","isBlocking":true,
       "questions":[{"id":"lang","header":"Language","question":"Which language?",
          "isSecret":false,"isOther":true,"options":[{"label":"Rust","description":"Native"}]}]
    }})
}

#[tokio::test]
async fn question_validates_owner_and_replies_only_to_the_request() {
    let answer = json!({"answers":{"lang":{"answers":["Rust"]}}});
    let (mut waiting, question) = Waiting::open(&prompt(), "t", "x").unwrap();
    question.reply.send(answer.clone()).unwrap();
    assert_eq!(waiting.response().await, json!({"id":9,"result":answer}));
    for (path, bad) in [
        ("/params/questions/0/isSecret", json!(true)),
        ("/params/threadId", json!("foreign")),
        ("/params/turnId", json!("old")),
        ("/params/questions/0/id", json!("")),
        ("/params/questions", json!([])),
        ("/method", json!("item/permissions/requestApproval")),
    ] {
        let mut msg = prompt();
        *msg.pointer_mut(path).unwrap() = bad;
        assert!(Waiting::open(&msg, "t", "x").is_none());
    }
}

#[tokio::test]
async fn closing_question_cannot_post_an_answer_to_a_later_request() {
    let (waiting, question) = Waiting::open(&prompt(), "t", "x").unwrap();
    let closed = json!({"method":"serverRequest/resolved","params":{"threadId":"t","requestId":9}});
    assert!(waiting.resolved(&closed, "t"));
    assert!(!waiting.resolved(&closed, "other"));
    drop(waiting);
    assert!(question.reply.send(json!({})).is_err());
    let (mut waiting, question) = Waiting::open(&prompt(), "t", "x").unwrap();
    drop(TextEvent::Question(question));
    assert_eq!(
        waiting.response().await,
        json!({"id":9,"result":{"answers":{}}})
    );
}

#[tokio::test]
async fn mcp_requires_explicit_typed_answers_and_safe_urls() {
    let mut msg = json!({"id":33,"method":"mcpServer/elicitation/request","params":{
        "threadId":"t","turnId":"x","mode":"form","serverName":"demo","message":"Choose",
        "requestedSchema":{"type":"object","properties":{"count":{"type":"integer","minimum":1},"ok":{"type":"boolean"}},"required":["count"]}}});
    let parse = |msg: &Value| {
        Waiting::for_turn(msg, "t", "x", crate::ChatMode::Ask, &Default::default()).unwrap()
    };
    let (mut w, q) = parse(&msg);
    let form = q.mcp.unwrap();
    assert!(
        form.answer(&json!({"action":"accept","content":{"answer_0":"0"}}))
            .is_err()
    );
    let reply = form
        .answer(&json!({"action":"accept","content":{"answer_0":"3","answer_1":"false"}}))
        .unwrap();
    q.reply.send(reply).unwrap();
    assert_eq!(
        w.response().await["result"]["content"],
        json!({"count":3,"ok":false})
    );
    msg["params"]["mode"] = json!("url");
    msg["params"]["url"] = json!("https://example.org/");
    let (mut w, q) = parse(&msg);
    assert!(q.mcp.unwrap().url().is_some());
    drop(q.reply);
    assert_eq!(w.response().await["result"]["action"], "cancel");
    msg["params"]["url"] = json!("file:///private");
    let (_, q) = parse(&msg);
    assert!(q.mcp.unwrap().unsupported());
}
