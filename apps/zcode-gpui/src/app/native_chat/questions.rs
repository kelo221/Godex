//! The native entry owns the one-shot reply. The conversation holds only the
//! card rendered by the existing user-input stepper.
use super::{AppState, Context, Uuid, oneshot};
use crate::conversation::interactions::PendingInteraction;
use godex_codex_bridge::PlanQuestion;
use serde_json::{Map, Value, json};

const ASYNC_PREFIX: &str = "godex-question:async:";
const PREFIX: &str = "godex-question:";

pub(super) struct Pending {
    mcp: Option<godex_codex_bridge::McpPrompt>,
    approval: bool,
    interaction_id: String,
    ids: Vec<String>,
    reply: oneshot::Sender<Value>,
}

impl Pending {
    fn resolve(self, answer: &Value) {
        if self.approval {
            let decision = if answer["optionId"] == "allowOnce" {
                "accept"
            } else {
                "decline"
            };
            let _ = self.reply.send(json!({"decision":decision}));
            return;
        }
        let mut answers = Map::new();
        if answer["action"] == "accept" {
            // Prompt text need not be unique. Use the stepper's positional
            // answers, preserving skipped questions and commas in labels.
            for (i, id) in self.ids.into_iter().enumerate() {
                let values: Vec<_> = answer["content"][format!("answer_{i}")]
                    .as_str()
                    .into_iter()
                    .collect();
                answers.insert(id, json!({"answers": values}));
            }
        }
        let _ = self.reply.send(json!({"answers": answers}));
    }
}

impl AppState {
    pub(super) fn native_question(
        &mut self,
        sid: &str,
        question: PlanQuestion,
        cx: &mut Context<Self>,
    ) {
        let (Some(entry), Some(chat)) = (
            self.native_threads.entries.get_mut(sid),
            self.conversations.get_mut(sid),
        ) else {
            return;
        };
        if entry.question.is_some() || entry.stop.is_none() || question.reply.is_closed() {
            return;
        }
        let interaction_id = format!("{PREFIX}{}", Uuid::now_v7());
        let Some(ids) = question
            .questions
            .iter()
            .map(|q| q["id"].as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        let approval = question.approval.is_some();
        let source = if let Some(summary) = question.approval {
            use crate::shared::i18n::label;
            let mcp = question.mcp.as_ref();
            let mut options =
                vec![json!({"optionId":"deny","kind":"deny","label":label("Decline","拒绝")})];
            if !mcp.is_some_and(|m| m.unsupported()) {
                let accept = if mcp.and_then(|m| m.url()).is_some() {
                    label("Open in browser", "在浏览器中打开")
                } else {
                    label("Allow once", "允许一次")
                };
                options.push(json!({"optionId":"allowOnce","kind":"allowOnce","label":accept}));
            }
            json!({"interactionId":interaction_id,"kind":"permission","payload":{
                "toolName":if mcp.is_some(){"MCP"}else{"Codex"},"summary":summary,
                "options":options
            }})
        } else {
            json!({
                "interactionId": interaction_id,
                "kind": "userInput",
                "payload": {"questions": question.questions}
            })
        };
        let Some(card) = PendingInteraction::from_value(&source) else {
            return;
        };
        entry.question = Some(Pending {
            mcp: question.mcp,
            approval,
            interaction_id,
            ids,
            reply: question.reply,
        });
        // 同步请求会阻塞后端，必须排在仍可稍后回答的异步问题前面。
        chat.pending_interactions.insert(0, card);
        cx.notify();
    }

    pub(super) fn native_async_questions(
        &mut self,
        sid: &str,
        run: Uuid,
        id: &str,
        questions: Vec<godex_codex_bridge::AsyncQuestion>,
    ) {
        let Some(chat) = self.conversations.get_mut(sid) else {
            return;
        };
        let questions: Vec<_> = questions
            .into_iter()
            .map(|q| {
                let options: Vec<_> = q
                    .options
                    .into_iter()
                    .flatten()
                    .map(|label| json!({"label": label}))
                    .collect();
                json!({"question": q.title, "options": options})
            })
            .collect();
        if let Some(card) = PendingInteraction::from_value(&json!({
            "interactionId": format!("{ASYNC_PREFIX}{run}:{id}"),
            "kind": "userInput", "payload": {"questions": questions}
        })) {
            chat.pending_interactions.push(card);
        }
    }

    fn resolve_async_question(
        &mut self,
        sid: &str,
        iid: &str,
        answer: &Value,
        cx: &mut Context<Self>,
    ) {
        let Some(card) = self
            .conversations
            .get(sid)
            .and_then(|chat| chat.pending_interactions.first())
            .filter(|card| card.interaction_id == iid)
        else {
            return;
        };
        // 异步工具已返回，没有等待中的 RPC。复用同一会话的追加消息通道，空闲时恢复原线程。
        if answer["action"] == "accept" {
            let text = card
                .questions
                .iter()
                .enumerate()
                .filter_map(|(i, q)| {
                    let value = answer["content"][format!("answer_{i}")].as_str()?.trim();
                    if value.is_empty() {
                        return None;
                    }
                    Some(format!("Question: {}\nAnswer: {value}", q.question))
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            // 空回车不等于主动拒绝，只有成功投递或用户明确关闭才能移除问题。
            if text.is_empty() {
                self.push_error(
                    crate::shared::i18n::label(
                        "Choose an option or type an answer before submitting.",
                        "请先选择选项或输入答案。",
                    )
                    .into(),
                );
                cx.notify();
                return;
            }
            if !self.send_native_with_delivery(&text, vec![], Some("guide"), cx) {
                return;
            }
        }
        if let Some(chat) = self.conversations.get_mut(sid) {
            chat.pending_interactions
                .retain(|p| p.interaction_id != iid);
        }
        cx.notify();
    }

    fn take_native_question(&mut self, sid: &str) -> Option<Pending> {
        let pending = self.native_threads.entries.get_mut(sid)?.question.take()?;
        if let Some(chat) = self.conversations.get_mut(sid) {
            chat.pending_interactions
                .retain(|pi| pi.interaction_id != pending.interaction_id);
        }
        Some(pending)
    }

    pub(super) fn clear_native_question(&mut self, sid: &str) {
        drop(self.take_native_question(sid));
    }

    /// Also consume stale clicks after navigation or cancellation. A native
    /// question must never become a V4 command on the newly selected chat.
    pub(crate) fn resolve_native_question(
        &mut self,
        sid: &str,
        interaction_id: &str,
        answer: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(entry) = self.native_threads.entries.get(sid) else {
            return interaction_id.starts_with(PREFIX);
        };
        if interaction_id.starts_with(ASYNC_PREFIX) {
            self.resolve_async_question(sid, interaction_id, answer, cx);
            return true;
        }
        if entry.stop.is_some()
            && entry
                .question
                .as_ref()
                .is_some_and(|p| p.interaction_id == interaction_id)
        {
            // 校验失败保留卡片及草稿。仅真实点击允许后才交给系统浏览器。
            if let Some(mcp) = entry.question.as_ref().and_then(|p| p.mcp.as_ref()) {
                let result = match mcp.answer(answer) {
                    Ok(result) => result,
                    Err(message) => {
                        self.push_error(message);
                        cx.notify();
                        return true;
                    }
                };
                let url = mcp.url().map(str::to_owned);
                let accepted = result["action"] == "accept";
                if let Some(pending) = self.take_native_question(sid)
                    && pending.reply.send(result).is_ok()
                    && accepted
                    && let Some(url) = url
                {
                    cx.open_url(&url);
                }
            } else if let Some(pending) = self.take_native_question(sid) {
                pending.resolve(answer);
            }
            cx.notify();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::native_chat::{TextEvent, local};
    use crate::app::test_support::RUNTIME_TEST_LOCK;
    use crate::conversation::interactions::{decline_answer, option_answer, questions_answer};
    use gpui::TestApp;
    use std::collections::HashMap;

    #[test]
    fn async_questions_route_once_and_survive_completion() {
        let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = TestApp::new();
        let state = app.new_entity(AppState::for_test);
        app.update_entity(&state, |s, cx| {
            s.native.test_catalog();
            let ws = s.workspaces[0].key.clone();
            let mut sid = local("real");
            let run = Uuid::now_v7();
            let (stop, _) = oneshot::channel();
            s.begin_native(&ws, &sid, "Ask", run, stop, cx);
            s.native_event(&mut sid, run, TextEvent::Started("real".into()), cx);
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            s.native_threads.entries.get_mut(&sid).unwrap().followups.tx = Some(tx);
            let event = |id: &str| TextEvent::AsyncQuestions {
                id: id.into(),
                questions: serde_json::from_value(json!([
                    {"title":"Which?","options":["A","B"]},{"title":"Why?"}
                ]))
                .unwrap(),
            };
            s.native_event(&mut sid, run, event("a"), cx);
            s.native_event(&mut sid, run, event("b"), cx);
            let pi = &s.conversations[&sid].pending_interactions[0];
            let iid = pi.interaction_id.clone();
            assert_eq!(pi.questions[0].options[1].value, "B");
            s.resolve_interaction(&iid, json!({"action":"accept","content":{}}), cx);
            assert_eq!(s.conversations[&sid].pending_interactions.len(), 2);
            assert!(rx.try_recv().is_err());
            let pi = &s.conversations[&sid].pending_interactions[0];
            let answer = questions_answer(
                &pi.questions,
                &HashMap::from([(0, vec!["B".into()])]),
                &HashMap::from([(1, "custom".into())]),
            );
            let (blocking, _reply) = request();
            s.native_event(&mut sid, run, blocking, cx);
            assert_ne!(
                s.conversations[&sid].pending_interactions[0].interaction_id,
                iid
            );
            s.resolve_interaction(&iid, answer.clone(), cx);
            assert!(rx.try_recv().is_err());
            s.native_event(&mut sid, run, TextEvent::QuestionClosed, cx);
            s.active = Some("legacy".into());
            s.resolve_interaction(&iid, answer.clone(), cx);
            assert!(rx.try_recv().is_err());
            s.active = Some(sid.clone());
            s.resolve_interaction(&iid, answer.clone(), cx);
            s.resolve_interaction(&iid, answer, cx);
            let msg = rx.try_recv().unwrap();
            assert!(!msg.queue);
            assert_eq!(
                msg.text,
                "Question: Which?\nAnswer: B\n\nQuestion: Why?\nAnswer: custom"
            );
            assert!(rx.try_recv().is_err());
            s.native_event(&mut sid, run, TextEvent::Accepted(msg.id), cx);
            s.finish_native(&sid, run, true, cx);
            let cards = &s.conversations[&sid].pending_interactions;
            assert_eq!(cards.len(), 1);
            let second = cards[0].interaction_id.clone();
            s.resolve_interaction(&second, decline_answer(), cx);
            assert!(s.conversations[&sid].pending_interactions.is_empty());
        });
    }
    fn request() -> (TextEvent, oneshot::Receiver<Value>) {
        let (reply, rx) = oneshot::channel();
        let questions = vec![
            json!({"id":"first", "header":"Scope", "question":"Which?", "isOther":true,
                "options":[{"label":"A, B","description":"Use both"}]}),
            json!({"id":"second","header":"Details","question":"Which?", "options":null}),
            json!({"id":"third","header":"Extra","question":"Other?", "options":null}),
        ];
        (
            TextEvent::Question(PlanQuestion {
                mcp: None,
                questions,
                reply,
                approval: None,
            }),
            rx,
        )
    }

    #[test]
    fn native_permissions_allow_once_or_decline_without_legacy_routing() {
        let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = TestApp::new();
        let state = app.new_entity(AppState::for_test);
        app.update_entity(&state, |s, cx| {
            s.native.test_catalog();
            let ws = s.workspaces[0].key.clone();
            let mut sid = local("real");
            let run = Uuid::now_v7();
            let (stop, _) = oneshot::channel();
            s.begin_native(&ws, &sid, "Check", run, stop, cx);
            s.native_event(&mut sid, run, TextEvent::Started("real".into()), cx);
            s.active = Some(sid.clone());
            for (choice, decision) in [("allowOnce", "accept"), ("deny", "decline")] {
                let (reply, mut rx) = oneshot::channel();
                let event = TextEvent::Question(PlanQuestion {
                    mcp: None,
                    approval: Some("cargo check".into()),
                    questions: vec![],
                    reply,
                });
                s.native_event(&mut sid, run, event, cx);
                let card = &s.conversations[&sid].pending_interactions[0];
                assert_eq!(card.kind, "permission");
                assert_eq!(card.text, "cargo check");
                assert!(card.full_access.is_none());
                assert_eq!(card.options.len(), 2);
                let id = card.interaction_id.clone();
                let option = card.options.iter().find(|o| o.option_id == choice).unwrap();
                s.resolve_interaction(&id, option_answer(&option.option_id), cx);
                assert_eq!(rx.try_recv().unwrap(), json!({"decision":decision}));
                assert!(s.conversations[&sid].pending_interactions.is_empty());
                assert!(s.workspaces[0].pending.is_empty());
            }
        });
    }

    #[test]
    fn native_plan_answers_keep_question_ids_and_never_reach_legacy() {
        let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = TestApp::new();
        let state = app.new_entity(AppState::for_test);
        app.update_entity(&state, |s, cx| {
            s.native.test_catalog();
            let ws = s.workspaces[0].key.clone();
            let mut sid = local("real");
            let run = Uuid::now_v7();
            let (stop, _) = oneshot::channel();
            s.begin_native(&ws, &sid, "Plan", run, stop, cx);
            s.native_event(&mut sid, run, TextEvent::Started("real".into()), cx);
            let (event, mut rx) = request();
            s.native_event(&mut sid, run, event, cx);
            let pi = &s.conversations[&sid].pending_interactions[0];
            assert_eq!(pi.kind, "userInput");
            assert_eq!(pi.questions[0].header, "Scope");
            let choice = &pi.questions[0].options[0];
            assert_eq!(choice.description, "Use both");
            let iid = pi.interaction_id.clone();
            let answer = questions_answer(
                &pi.questions,
                &HashMap::from([(0, vec![choice.value.clone()])]),
                &HashMap::from([(1, " custom ".into())]),
            );
            s.active = Some("legacy".into());
            s.conversations.entry("legacy".into()).or_default();
            s.resolve_interaction(&iid, decline_answer(), cx);
            assert!(!s.conversations["legacy"].resolving.contains(&iid));
            assert!(s.workspaces[0].pending.is_empty());
            s.active = Some(sid.clone());
            s.resolve_interaction(&iid, answer, cx);
            let expected = json!({"answers": {
                "first": {"answers": ["A, B"]},
                "second": {"answers": ["custom"]},
                "third": {"answers": []}
            }});
            assert_eq!(rx.try_recv().unwrap(), expected);
            assert!(s.conversations[&sid].pending_interactions.is_empty());
            let (event, mut rx) = request();
            s.native_event(&mut sid, run, event, cx);
            s.resolve_interaction(&iid, decline_answer(), cx);
            let next = s.conversations[&sid].pending_interactions[0]
                .interaction_id
                .clone();
            s.resolve_interaction(&next, decline_answer(), cx);
            assert_eq!(rx.try_recv().unwrap(), json!({"answers":{}}));
            let (event, mut rx) = request();
            s.native_event(&mut sid, run, event, cx);
            s.native_event(&mut sid, Uuid::now_v7(), TextEvent::QuestionClosed, cx);
            assert_eq!(s.conversations[&sid].pending_interactions.len(), 1);
            s.native_event(&mut sid, run, TextEvent::QuestionClosed, cx);
            assert_eq!(rx.try_recv(), Err(oneshot::error::TryRecvError::Closed));
            assert!(s.conversations[&sid].pending_interactions.is_empty());
            let (event, mut rx) = request();
            s.native_event(&mut sid, run, event, cx);
            s.stop_native();
            s.finish_native(&sid, run, true, cx);
            assert!(s.conversations[&sid].pending_interactions.is_empty());
            assert_eq!(rx.try_recv(), Err(oneshot::error::TryRecvError::Closed));
            assert!(s.workspaces[0].pending.is_empty());
        });
    }
}
