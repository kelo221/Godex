//! Native threads have their own process, identity and admission path. Only the
//! transcript view and task tracker are shared with compatibility sessions.
use super::{root::RootView, store::AppState};
use crate::conversation::model::{ConversationState, Row, format_preview};
use crate::shared::i18n::label;
use futures::{StreamExt, channel::mpsc};
use godex_codex_bridge::{Server, TextEvent, TextTurn, TurnText};
use gpui::{AnyElement, Context, div, prelude::*};
use serde_json::json;
use std::{collections::HashMap, io};
use tokio::sync::oneshot;
use uuid::Uuid;

mod capabilities;
mod dispatch;
mod history;
mod mode;
mod questions;
mod review;
mod schedules;
mod sessions;
mod worker_view;
mod workflows;
use dispatch::{agy_id, server};
pub(super) use dispatch::{is_agy, worker};
use history::append;
#[cfg(test)]
#[path = "native_chat_tests.rs"]
mod tests;

#[derive(Default)]
pub(crate) struct Threads {
    pub(crate) slash: HashMap<
        String,
        crate::backend::inspection::QueryState<Vec<crate::composer::slash::SlashCommand>>,
    >,
    pub(crate) modes: crate::shared::settings::NativeModes,
    entries: HashMap<String, Entry>,
    drafts: HashMap<String, mode::Selection>,
    reminders: HashMap<String, Vec<schedules::Reminder>>,
    account_epoch: u64,
    indexes:
        HashMap<std::path::PathBuf, tokio::sync::mpsc::Sender<godex_codex_bridge::DesktopCall>>,
}

#[derive(Default)]
struct Followups {
    tx: Option<tokio::sync::mpsc::UnboundedSender<godex_codex_bridge::Followup>>,
    next: u64,
    drafts: std::collections::BTreeMap<u64, (bool, String)>,
}

struct Entry {
    attention: bool,
    followups: Followups,
    explorer_rows: HashMap<String, u64>,
    mode: mode::Selection,
    proposal: Option<u64>,
    question: Option<questions::Pending>,
    ws: String,
    title: String,
    remote: Option<String>,
    updated: i64,
    running: Option<Uuid>,
    stop: Option<oneshot::Sender<()>>,
    loading: bool,
    stopped: bool,
    admitted: bool,
    full_access_at_start: bool,
    planning_at_start: bool,
    review: review::Review,
}

fn local(id: &str) -> String {
    format!("godex-codex:{id}")
}

pub(crate) fn is_native_id(sid: &str) -> bool {
    sid.starts_with("godex-codex:") || is_agy(sid)
}
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

impl Threads {
    pub(crate) fn has(&self, sid: &str) -> bool {
        self.entries.contains_key(sid)
    }
    pub(crate) fn title(&self, sid: &str) -> String {
        self.entries[sid].title.clone()
    }
}

impl AppState {
    pub(crate) fn native_chat(&self) -> bool {
        self.native.enabled
            && !self.phone_client.enabled
            && self
                .active
                .as_ref()
                .is_none_or(|sid| self.native_threads.has(sid))
    }

    pub(super) fn native_pending(&self) -> Option<String> {
        if !self.native_chat() {
            return None;
        }
        let drafts = &self
            .native_threads
            .entries
            .get(self.active.as_ref()?)?
            .followups
            .drafts;
        let (queued, text) = drafts.values().next()?;
        let status = if *queued {
            label("Queued", "已排队")
        } else {
            label("Steering", "正在引导")
        };
        Some(format!(
            "{status} ({})  {}",
            drafts.len(),
            format_preview(text, 80)
        ))
    }

    pub(crate) fn stop_native(&mut self) {
        if let Some(sid) = self.active.as_ref()
            && let Some(entry) = self.native_threads.entries.get_mut(sid)
            && let Some(stop) = entry.stop.take()
        {
            let _ = stop.send(());
        }
    }

    #[cfg(test)]
    pub(crate) fn send_native(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        self.send_native_with_delivery(text, vec![], None, cx)
    }

    pub(crate) fn send_native_with_delivery(
        &mut self,
        text: &str,
        attachments: Vec<crate::composer::attachment::AttachmentRef>,
        delivery: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Err(message) = self.launch_native(text, attachments, delivery, cx) {
            self.push_error(message.to_owned());
            cx.notify();
            return false;
        }
        true
    }

    fn launch_native(
        &mut self,
        text: &str,
        attachments: Vec<crate::composer::attachment::AttachmentRef>,
        delivery: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if self.is_read_only_view()
            || self.composer_intent != crate::conversation::msg_actions::ComposerIntent::Send
        {
            return Err(label(
                "Sending is unavailable in this view. Your draft was kept.",
                "此视图无法发送消息，已保留草稿。",
            ));
        }
        // 原来只传递是否有附件，导致原生回合拿不到本地路径。先校验再修改计划模式或草稿。
        let media: Vec<_> = attachments
            .iter()
            .map(|a| std::path::PathBuf::from(&a.reference))
            .collect();
        if !media.is_empty() {
            if self.uses_agy() {
                return Err(label(
                    "Attachments require native Codex.",
                    "附件需要原生 Codex。",
                ));
            }
            let model = self
                .native
                .selected()
                .and_then(|(id, _)| self.native.models().iter().find(|m| m.id == id))
                .ok_or_else(|| label("Choose a model before attaching media.", "请先选择模型。"))?;
            for (file, a) in media.iter().zip(&attachments) {
                if model.check_media(file).is_err() {
                    return Err(if a.mime.starts_with("audio/") {
                        label(
                            "Choose an audio-capable model for this file. Your draft was kept.",
                            "请选择支持音频的模型，已保留草稿。",
                        )
                    } else {
                        label(
                            "Unsupported file or model. Attach an image, audio or video. Your draft was kept.",
                            "文件或模型不支持，请添加图片、音频或视频。已保留草稿。",
                        )
                    });
                }
            }
        }
        let ws_key = self.active_ws_key();

        if let Some(sid) = self.active.as_ref()
            && !is_agy(sid)
            && let Some(entry) = self.native_threads.entries.get(sid)
            && entry.running.is_some()
        {
            // 运行中的原生会话只向当前轮次投递，旧会话和已停止的轮次不得接收。
            if !media.is_empty() {
                return Err(label(
                    "Wait for this turn to finish before sending attachments. Your draft was kept.",
                    "请等待本轮结束再发送附件，已保留草稿。",
                ));
            }
            let unavailable = label(
                "Follow-up unavailable. Your draft was kept.",
                "无法追加消息，已保留草稿。",
            );
            if entry.stop.is_none()
                || ws_key.as_ref() != Some(&entry.ws)
                || entry.loading
                || text.starts_with('/')
                || text.is_empty()
                || !self.conversations.contains_key(sid)
            {
                return Err(unavailable);
            }
            let queue = delivery
                .unwrap_or_else(|| crate::shared::followup_setting::preferred_followup_mode(cx))
                == "queue";
            let task_snapshot = self.task_board().and_then(|board| board.native_context());
            let follow = &mut self.native_threads.entries.get_mut(sid).unwrap().followups;
            follow.next += 1;
            let id = follow.next;
            follow
                .tx
                .as_ref()
                .ok_or(unavailable)?
                .send(godex_codex_bridge::Followup {
                    id,
                    queue,
                    context: task_snapshot,
                    text: text.into(),
                })
                .map_err(|_| unavailable)?;
            follow.drafts.insert(id, (queue, text.into()));
            cx.notify();
            return Ok(());
        }
        let task = self.native_plan_shortcut(text, cx)?;
        let text = task.as_deref().unwrap_or(text);
        if text.is_empty() && media.is_empty() {
            return Ok(());
        }
        let route = self.native_route()?;
        let (model, effort) = route.choice(self)?;
        let ws = self
            .active_ws_key()
            .ok_or_else(|| label("Select a workspace.", "请选择工作区。"))?;
        let workspace = self
            .active_workspace_path()
            .ok_or_else(|| label("Workspace unavailable.", "工作区不可用。"))?;
        let run = Uuid::now_v7();
        let mut sid = self
            .active
            .clone()
            .unwrap_or_else(|| route.session_id(&run.to_string()));
        let mut context = None;
        let thread = if self.active.is_some() {
            let Some(entry) = self.native_threads.entries.get(&sid).filter(|e| {
                e.ws == ws
                    && !e.loading
                    && e.running.is_none()
                    && self.conversations.contains_key(&sid)
            }) else {
                return Err(label(
                    "Wait for the chat to be ready. Your draft was kept.",
                    "请等待会话就绪，已保留草稿。",
                ));
            };
            let remote = entry.remote.clone();
            let mut payload = json!({});
            if !self.attach_task_context(&ws, &sid, &mut payload, cx) {
                return Err(label(
                    "Wait for the checklist to load.",
                    "请等待任务列表加载。",
                ));
            }
            context = payload
                .pointer("/genUiContext/0/state")
                .map(|v| v.to_string());
            remote
        } else {
            None
        };
        let req = TextTurn {
            mode: self.native_request_mode(),
            thread,
            workspace,
            model,
            effort,
            text: text.into(),
            context,
        };
        let (tx, mut rx) = mpsc::unbounded();
        let (stop, cancel) = oneshot::channel();
        let tools = self.native_desktop_tools(cx);
        let (follow_tx, follow_rx) = tokio::sync::mpsc::unbounded_channel();
        worker(async move {
            let result = route
                .run(
                    req,
                    |event| {
                        let _ = tx.unbounded_send(Ok(event));
                    },
                    cancel,
                    follow_rx,
                    tools,
                    media,
                )
                .await;
            let _ = tx.unbounded_send(Err(result.is_ok()));
        })
        .map_err(|_| label("Could not start the agent.", "无法启动智能体。"))?;
        self.begin_native(&ws, &sid, text, run, stop, cx);
        if let Some(Row::UserInput {
            attachments: slot, ..
        }) = self
            .conversations
            .get_mut(&sid)
            .and_then(|c| c.rows.values_mut().next_back())
        {
            *slot = attachments;
        }
        self.native_threads
            .entries
            .get_mut(&sid)
            .unwrap()
            .followups
            .tx = Some(follow_tx);
        cx.spawn(async move |this, cx| {
            let ok = loop {
                match rx.next().await {
                    Some(Ok(event)) => {
                        if this
                            .update(cx, |s, cx| s.native_event(&mut sid, run, event, cx))
                            .is_err()
                        {
                            return;
                        }
                    }
                    Some(Err(ok)) => break ok,
                    None => break false,
                }
            };
            let _ = this.update(cx, |s, cx| s.finish_native(&sid, run, ok, cx));
        })
        .detach();
        Ok(())
    }

    fn begin_native(
        &mut self,
        ws: &str,
        sid: &str,
        text: &str,
        run: Uuid,
        stop: oneshot::Sender<()>,
        cx: &mut Context<Self>,
    ) {
        let mode = self.take_native_draft_mode(ws, sid);
        let supported = !is_agy(sid) && (self.active.is_none() || self.has_review_board(ws, sid));
        let entry = self
            .native_threads
            .entries
            .entry(sid.to_string())
            .or_insert_with(|| Entry {
                attention: false,
                explorer_rows: HashMap::new(),
                mode,
                proposal: None,
                question: None,
                ws: ws.into(),
                title: format_preview(text, 60),
                remote: None,
                updated: now(),
                running: None,
                followups: Default::default(),
                stop: None,
                loading: false,
                stopped: false,
                admitted: false,
                full_access_at_start: false,
                planning_at_start: false,
                review: Default::default(),
            });
        entry.proposal = None;
        entry.review = Default::default();
        entry.review.supported = supported;
        entry.full_access_at_start = entry.mode.full_access();
        entry.planning_at_start = entry.mode.plan;
        entry.running = Some(run);
        entry.stop = Some(stop);
        entry.updated = now();
        entry.stopped = false;
        entry.admitted = false;
        let key = self.active.clone().unwrap_or_else(|| format!("draft:{ws}"));
        self.session_drafts.remove(&key);
        self.draft_submission_overrides.remove(&key);
        self.active = Some(sid.into());
        self.active_workspace = Some(ws.into());
        self.draft = false;
        let c = self.conversations.entry(sid.into()).or_default();
        append(c, TurnText::User(text.into()));
        c.phase = "running".into();
        c.can_stop = true;
        cx.notify();
    }

    fn native_event(
        &mut self,
        sid: &mut String,
        run: Uuid,
        event: TextEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self
            .native_threads
            .entries
            .get_mut(sid)
            .filter(|e| e.running == Some(run))
        else {
            return;
        };
        let ws = entry.ws.clone();
        match event {
            TextEvent::Started(id) => {
                let key = if is_agy(sid) { agy_id(&id) } else { local(&id) };
                let first = entry.remote.is_none();
                let selection = entry.mode;
                entry.remote = Some(id);
                entry.admitted = true;
                if key != *sid {
                    let entry = self.native_threads.entries.remove(sid).unwrap();
                    self.native_threads.entries.insert(key.clone(), entry);
                    if let Some(c) = self.conversations.remove(sid) {
                        self.conversations.insert(key.clone(), c);
                    }
                    if self.active.as_ref() == Some(sid) {
                        self.active = Some(key.clone());
                    }
                    if let Some(draft) = self.session_drafts.remove(sid) {
                        self.session_drafts.insert(key.clone(), draft);
                    }
                    *sid = key;
                }
                if first && !is_agy(sid) {
                    self.remember_native_mode(&ws, Some(sid), selection, cx);
                }
                if let Some(voice) = self.voice.as_mut() {
                    voice.ledger.turn_started(sid);
                }
                self.task_frame(&ws, sid, &json!({}), false, cx);
            }
            TextEvent::Reviewing => {
                if let Some(c) = self.conversations.get_mut(sid) {
                    append(
                        c,
                        TurnText::Assistant(
                            "Godex is checking unfinished tasks and verification evidence.".into(),
                        ),
                    );
                }
            }
            TextEvent::Check { key, kind, ok } => entry.review.observe(key, &kind, ok),
            TextEvent::ContextUsage {
                used,
                limit,
                cache_counts,
            } => {
                if let Some(c) = self.conversations.get_mut(sid) {
                    c.context_window = Some(crate::conversation::context_usage::ContextWindow {
                        used: used as f64,
                        max: limit as f64,
                        cache_hit_rate: cache_counts
                            .map(|(input, cached)| cached as f64 / input as f64),
                        segments: vec![],
                    });
                }
            }
            TextEvent::Command(row) => {
                if let Some(c) = self.conversations.get_mut(sid) {
                    history::command(c, row);
                }
            }
            TextEvent::Desktop(call) => {
                if entry.stop.is_some() && !call.reply.is_closed() {
                    if call.name == "__review" {
                        self.review_boundary(sid, call, cx);
                    } else {
                        self.native_desktop_call(sid, call, cx);
                    }
                }
            }
            TextEvent::DesktopFinished { key, ok, catalog } => {
                if let Some(c) = self.conversations.get_mut(sid) {
                    if let Some(result) = catalog {
                        for row in c.rows.values_mut().rev() {
                            if let Row::ToolCall {
                                tool_call_id,
                                tool_name,
                                output_text,
                                ..
                            } = row
                                && matches!(tool_name.as_str(), "ListModels" | "ListSubagents")
                                && tool_call_id.as_ref() == Some(&key)
                            {
                                *output_text = result;
                                break;
                            }
                        }
                    }
                    dispatch::finish_tool(c, Some(&key), if ok { "success" } else { "error" });
                }
            }
            TextEvent::Stopped => entry.stopped = true,
            TextEvent::Attention => {
                if entry.stop.is_some() {
                    // 紧急更新没有问卷，使用独立提醒，不能创建会阻塞输入框的假问题。
                    entry.attention = self.active.as_deref() != Some(sid);
                    if let Some(chat) = self.conversations.get_mut(sid) {
                        append(
                            chat,
                            TurnText::Assistant(label("**Agent update**", "**智能体提醒**").into()),
                        );
                    }
                    if !cfg!(test) {
                        crate::shared::os::notifications::notify_task_completed(
                            &entry.title,
                            label("An agent needs your attention", "智能体需要你关注"),
                            cx.active_window().is_some(),
                        );
                    }
                }
            }
            TextEvent::AsyncQuestions { id, questions } => {
                if entry.stop.is_some() {
                    self.native_async_questions(sid, run, &id, questions);
                    self.voice_pending(sid, false, cx);
                }
            }
            TextEvent::Question(q) => {
                self.native_question(sid, q, cx);
                self.voice_pending(sid, false, cx);
            }
            TextEvent::QuestionClosed => self.clear_native_question(sid),
            TextEvent::Exploring {
                key,
                model,
                task,
                named,
            } => {
                if let Some(c) = self.conversations.get_mut(sid) {
                    // 命名审查员与通用探索器共用调度器，名称由实际路由决定。
                    let title = if named {
                        model
                    } else {
                        format!("Explorer · {model}")
                    };
                    let row = dispatch::agent_started(c, title, task);
                    entry.explorer_rows.insert(key, row);
                }
            }
            TextEvent::WorkerChild { key, item } => {
                if let Some(row) = entry.explorer_rows.get(&key)
                    && let Some(c) = self.conversations.get_mut(sid)
                {
                    let nested = &mut c.worker_progress.entry(*row).or_default().nested;
                    if nested.len() < 128 {
                        nested.push(item);
                    }
                }
            }
            TextEvent::WorkerProgress {
                key,
                activity,
                delta,
            } => {
                if let Some(row) = entry.explorer_rows.get(&key)
                    && let Some(c) = self.conversations.get_mut(sid)
                {
                    c.worker_progress
                        .entry(*row)
                        .or_default()
                        .update(activity, delta);
                }
            }
            TextEvent::Explored { key, ok, report } => {
                if let Some(id) = entry.explorer_rows.remove(&key)
                    && let Some(c) = self.conversations.get_mut(sid)
                {
                    c.worker_progress.entry(id).or_default().finish(&report);
                    dispatch::explorer_finished(c, id, if ok { "completed" } else { "failed" });
                }
            }
            TextEvent::Delegating { model, task } => {
                if let Some(c) = self.conversations.get_mut(sid) {
                    dispatch::agent_started(c, format!("Antigravity · {model}"), task);
                }
            }
            TextEvent::DelegateFinished(ok) => {
                if let Some(c) = self.conversations.get_mut(sid) {
                    dispatch::delegate_finished(c, if ok { "completed" } else { "failed" });
                }
            }
            TextEvent::Boundary | TextEvent::Accepted(_) => {
                if let Some(c) = self.conversations.get_mut(sid) {
                    if let Some((_, Row::AssistantText { state, .. })) =
                        c.rows.iter_mut().next_back()
                    {
                        *state = "complete".into();
                    }
                    if let TextEvent::Accepted(id) = event
                        && let Some((queued, text)) = entry.followups.drafts.remove(&id)
                    {
                        entry.proposal = None;
                        if queued && let Some(voice) = self.voice.as_mut() {
                            voice.ledger.turn_started(sid);
                        }
                        append(c, TurnText::User(text));
                    }
                }
            }
            TextEvent::Rejected(id) => {
                if let Some((_, text)) = entry.followups.drafts.remove(&id) {
                    self.recover_followups(sid, text, cx);
                }
            }
            TextEvent::Proposal { id, text, complete } => {
                if let Some(c) = self.conversations.get_mut(sid) {
                    let row = history::proposal(c, &id, text, complete);
                    entry.proposal = if complete && entry.planning_at_start {
                        row
                    } else {
                        None
                    };
                }
            }
            TextEvent::Delta(delta) => {
                if let Some(c) = self.conversations.get_mut(sid) {
                    dispatch::delta(c, delta);
                }
            }
            TextEvent::Plan(steps) => {
                if !entry.planning_at_start && !steps.is_empty() {
                    entry.review.plan();
                }
                let items = steps
                    .into_iter()
                    .map(|s| json!({"content":s.step,"status":s.status}))
                    .collect::<Vec<_>>();
                let patch =
                    json!({"deltas":[{"op":"state.updated","patch":{"plan":{"items":items}}}]});
                if let Some(c) = self.conversations.get_mut(sid) {
                    c.apply_deltas(patch["deltas"].as_array().unwrap());
                }
                self.task_frame(&ws, sid, &patch, true, cx);
            }
        }
        self.refresh_worker_view(sid);
        cx.notify();
    }

    fn recover_followups(&mut self, sid: &str, mut text: String, cx: &mut Context<Self>) {
        if self.active.as_deref() == Some(sid) {
            self.composer.update(cx, |c, _| {
                if !c.text().is_empty() {
                    text.push_str("\n\n");
                    text.push_str(c.text());
                }
                c.set_text(&text);
            });
        } else {
            let draft = self.session_drafts.entry(sid.into()).or_default();
            if !draft.is_empty() {
                text.push_str("\n\n");
                text.push_str(draft);
            }
            *draft = text;
        }
        self.push_error(
            label(
                "Follow-up delivery unconfirmed. Check the restored draft before resending.",
                "追加消息未确认，请核对已恢复的草稿。",
            )
            .into(),
        );
    }

    fn finish_native(&mut self, sid: &str, run: Uuid, ok: bool, cx: &mut Context<Self>) {
        let Some(entry) = self
            .native_threads
            .entries
            .get_mut(sid)
            .filter(|e| e.running == Some(run))
        else {
            return;
        };
        let pending = std::mem::take(&mut entry.followups).drafts;
        entry.running = None;
        entry.stop = None;
        let ws = entry.ws.clone();
        let stopped = entry.stopped;
        let admitted = entry.admitted;
        let unresolved = entry.review.unresolved;
        if !ok || stopped || unresolved || !pending.is_empty() || !admitted {
            entry.proposal = None;
        }
        let explorers = std::mem::take(&mut entry.explorer_rows);
        self.clear_native_question(sid);
        let mut rejected_media = false;
        if let Some(c) = self.conversations.get_mut(sid) {
            rejected_media = !admitted
                && matches!(c.rows.values().next_back(),Some(Row::UserInput{attachments,..}) if !attachments.is_empty());
            for id in explorers.into_values() {
                dispatch::explorer_finished(c, id, if stopped { "cancelled" } else { "failed" });
            }
            dispatch::delegate_finished(c, if stopped { "cancelled" } else { "failed" });
            // 父连接结束后若缺少子任务的最终通知，不再把最后一次快照当作实时状态。
            for row in c.rows.values_mut() {
                if let Row::Subagent {
                    work_id: Some(key),
                    status,
                    ..
                } = row
                    && key.starts_with("thread:")
                    && status == "running"
                {
                    *status = "lost".into();
                }
            }
            dispatch::finish_tool(c, None, if stopped { "cancelled" } else { "error" });
            c.can_stop = false;
            if unresolved && !stopped {
                append(c,TurnText::Assistant("Godex couldn’t verify every planned task. Review the open items in Tasks before treating this work as complete.".into()));
            }
            c.phase = if stopped || !ok || unresolved {
                "interrupted"
            } else {
                "completedSuccess"
            }
            .into();
            if let Some((_, Row::AssistantText { state, .. })) = c.rows.iter_mut().next_back() {
                *state = "complete".into();
            }
            if !admitted && matches!(c.rows.values().next_back(), Some(Row::UserInput { .. })) {
                let empty = self.active.as_deref() == Some(sid)
                    && self.composer.read(cx).text().is_empty()
                    && self.composer.read(cx).attachments().is_empty();
                if empty
                    && let Some((
                        _,
                        Row::UserInput {
                            text, attachments, ..
                        },
                    )) = c.rows.pop_last()
                {
                    self.composer.update(cx, |c, cx| {
                        c.set_text(&text);
                        for a in attachments {
                            c.add_attachment(a, cx);
                        }
                    });
                } else if self.active.as_deref() != Some(sid)
                    && !self.session_drafts.contains_key(sid)
                    && matches!(c.rows.values().next_back(),Some(Row::UserInput{attachments,..}) if attachments.is_empty())
                    && let Some((_, Row::UserInput { text, .. })) = c.rows.pop_last()
                {
                    self.session_drafts.insert(sid.into(), text);
                }
            }
        }
        if !pending.is_empty() {
            self.recover_followups(
                sid,
                pending
                    .into_values()
                    .map(|(_, text)| text)
                    .collect::<Vec<_>>()
                    .join("\n\n"),
                cx,
            );
        }
        if admitted {
            self.task_frame(&ws, sid, &json!({}), true, cx);
        }
        // 后台会话不会触发当前视图的阶段变化，按实际完成的会话通知。
        if !cfg!(test) && ok && admitted && !stopped && !unresolved {
            crate::shared::os::notifications::notify_task_completed(
                &self.native_threads.title(sid),
                label("Task completed successfully", "任务已完成"),
                cx.active_window().is_some(),
            );
        }
        if !ok && rejected_media {
            self.push_error(label("Codex could not submit the media. Check the files, model support and FFmpeg for videos.", "媒体发送失败，请检查文件、模型支持和视频所需的 FFmpeg。").into());
        } else if !ok && is_agy(sid) {
            self.push_error(label("Antigravity could not confirm completion. Check agy login, quota and the selected model before retrying.", "Antigravity 无法确认完成，请在重试前检查 agy 登录、配额和所选模型。").into());
        } else if !ok {
            self.push_error(label("Codex could not confirm completion. Check your account and conversation before retrying.","Codex 无法确认完成，请在重试前检查账号和会话。").into());
        }
        self.refresh_worker_view(sid);
        cx.notify();
    }
}
