use super::*;
use crate::{
    backend::workspace::strip_verbatim_prefix, sessions::items::nav_row,
    shared::theme::active_theme,
};
use godex_codex_bridge::ThreadSummary;

impl AppState {
    pub(crate) fn native_account_changed(&mut self, signed_in: bool, cx: &mut Context<Self>) {
        self.native_threads.account_epoch += 1;
        self.native_threads.slash.clear();
        let epoch = self.native_threads.account_epoch;
        if !signed_in {
            self.native_threads.indexes.clear();
            self.native_threads.reminders.clear();
            self.native_threads.drafts.clear();
            self.native_threads.modes.clear();
            if self
                .active
                .as_ref()
                .is_some_and(|sid| self.native_threads.has(sid) && !is_agy(sid))
            {
                self.active = None;
                self.draft = true;
                // The composer may hold a new unsent draft when the account signs out.
                self.composer_intent = Default::default();
            }
            self.native_threads.entries.retain(|id, e| {
                if is_agy(id) {
                    return true;
                }
                if let Some(stop) = e.stop.take() {
                    let _ = stop.send(());
                }
                self.conversations.remove(id);
                self.session_drafts.remove(id);
                false
            });
            cx.notify();
            return;
        }
        let (tx, rx) = oneshot::channel();
        let _ = worker(async move {
            let result = async {
                let mut server = server().await?;
                let list = server.threads().await;
                let _ = server.shutdown().await;
                list
            }
            .await;
            let _ = tx.send(result);
        });
        cx.spawn(async move |this, cx| {
            let list = rx.await;
            let _ = this.update(cx, |s, cx| {
                if epoch != s.native_threads.account_epoch {
                    return;
                }
                if let Ok(Ok(list)) = list {
                    s.merge_threads(list);
                } else {
                    s.push_error(
                        label(
                            "Could not load Codex history. Refresh your account to retry.",
                            "无法加载 Codex 历史记录，请刷新账号重试。",
                        )
                        .into(),
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn merge_threads(&mut self, threads: Vec<ThreadSummary>) {
        for thread in threads {
            let ws = strip_verbatim_prefix(&thread.cwd.to_string_lossy());
            let title = thread
                .name
                .filter(|n| !n.trim().is_empty())
                .unwrap_or(thread.preview);
            let title = if title.trim().is_empty() {
                "Codex".to_owned()
            } else {
                format_preview(&title, 60)
            };
            self.native_threads
                .entries
                .entry(local(&thread.id))
                // 旧版只插入新会话，刷新后已有标题和排序一直过期。运行期间保持本地状态。
                .and_modify(|entry| {
                    if entry.ws == ws
                        && entry.running.is_none()
                        && !entry.loading
                        && thread.updated_at >= entry.updated
                    {
                        entry.title = title.clone();
                        entry.updated = thread.updated_at;
                    }
                })
                .or_insert(Entry {
                    attention: false,
                    explorer_rows: HashMap::new(),
                    mode: mode::Selection::restore(
                        &self.native_threads.modes,
                        &ws,
                        &local(&thread.id),
                    ),
                    proposal: None,
                    question: None,
                    ws,
                    title,
                    remote: Some(thread.id),
                    updated: thread.updated_at,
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
        }
    }

    pub(crate) fn load_native_history(&mut self, ws: &str, sid: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.native_threads.entries.get_mut(sid) else {
            return;
        };
        if entry.ws == ws {
            entry.attention = false;
        }
        if is_agy(sid) || entry.ws != ws || entry.loading || self.conversations.contains_key(sid) {
            return;
        }
        let Some(thread) = entry.remote.clone() else {
            return;
        };
        entry.loading = true;
        let path = std::path::PathBuf::from(&entry.ws);
        let sid = sid.to_string();
        let (tx, rx) = oneshot::channel();
        let _ = worker(async move {
            let result = async {
                let mut server = server().await?;
                let rows = server.thread_text(&thread, &path).await;
                let _ = server.shutdown().await;
                rows
            }
            .await;
            let _ = tx.send(result);
        });
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            let _ = this.update(cx, |s, cx| {
                let Some(entry) = s.native_threads.entries.get_mut(&sid).filter(|e| e.loading)
                else {
                    return;
                };
                entry.loading = false;
                if let Ok(Ok(messages)) = result {
                    let mut c = ConversationState::default();
                    for (message, at) in messages {
                        if matches!(&message,TurnText::Tool{name,..} if name=="Bash") {
                            command(&mut c, message);
                            continue;
                        }
                        let proposed = matches!(
                            &message,
                            TurnText::Proposal {
                                actionable: true,
                                ..
                            }
                        );
                        let row = append_at(&mut c, message, at);
                        if proposed {
                            entry.proposal = Some(row);
                            // 旧会话没有模式记录时，仅从最后成功回合的原生计划恢复只读模式。
                            if !s
                                .native_threads
                                .modes
                                .get(&entry.ws)
                                .is_some_and(|m| m.contains_key(&sid))
                            {
                                entry.mode.plan = true;
                            }
                        }
                    }
                    // 历史快照缺少结束事件时不能冒充正在运行的本地任务。
                    for row in c.rows.values_mut() {
                        if let Row::Subagent { status, .. } = row
                            && status == "running"
                        {
                            *status = "lost".into();
                        }
                    }
                    s.conversations.insert(sid, c);
                } else {
                    s.push_error(
                        label(
                            "Codex history unavailable. Reopen this chat to retry.",
                            "无法获取 Codex 历史记录，请重新打开对话。",
                        )
                        .into(),
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl RootView {
    pub(crate) fn native_rows(&self, ws: &str, cx: &Context<Self>) -> Vec<AnyElement> {
        let state = self.state.read(cx);
        let mut threads: Vec<_> = state
            .native_threads
            .entries
            .iter()
            .filter(|(_, e)| e.ws == ws)
            .collect();
        threads.sort_by_key(|(id, e)| (std::cmp::Reverse(e.updated), *id));
        threads
            .into_iter()
            .map(|(sid, entry)| {
                let selected = state.active.as_ref() == Some(sid);
                let sid = sid.clone();
                let key = ws.to_owned();
                let pending = state
                    .conversations
                    .get(&sid)
                    .is_some_and(|chat| !chat.pending_interactions.is_empty());
                let tag = match (is_agy(&sid), entry.loading || entry.running.is_some()) {
                    (false, _) if pending => "Codex ?",
                    (false, _) if entry.attention => "Codex !",
                    (true, true) => "agy …",
                    (true, false) => "agy",
                    (false, true) => "Codex …",
                    (false, false) => "Codex",
                };
                nav_row(sid.clone().into(), selected)
                    .child(div().text_color(active_theme().subtle).text_xs().child(tag))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(entry.title.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_settings(window, cx);
                        this.show_chat_page();
                        this.state.update(cx, |s, cx| {
                            if s.native_threads
                                .entries
                                .get(&sid)
                                .is_some_and(|e| e.ws == key)
                            {
                                s.select_session(&key, &sid, cx);
                            }
                        });
                    }))
                    .into_any_element()
            })
            .collect()
    }
}

pub(super) fn append(c: &mut ConversationState, text: TurnText) {
    append_at(c, text, Some(crate::shared::local_time::now_ms()));
}

pub(super) fn append_at(c: &mut ConversationState, text: TurnText, created_at: Option<u64>) -> u64 {
    let row_id = c.rows.keys().next_back().copied().unwrap_or_default() + 1;
    let entity_id = format!("codex-{row_id}");
    let row = match text {
        TurnText::Agent {
            report,
            key,
            role,
            task,
            status,
        } => {
            // 同一个原生子线程可同时收到协作工具与活动通知，按子线程 ID 更新原卡片。
            for (id, existing) in c.rows.iter_mut().rev() {
                if let Row::Subagent {
                    work_id: Some(work),
                    subagent_type,
                    summary_text,
                    status: current,
                    ..
                } = existing
                    && *work == key
                {
                    if subagent_type == "Codex" && role != "Codex" {
                        *subagent_type = role;
                    }
                    if !task.is_empty()
                        && (summary_text.is_empty() || summary_text.starts_with('/'))
                    {
                        *summary_text = task;
                    }
                    if current == "running" || status != "running" {
                        *current = status;
                    }
                    if !report.is_empty() {
                        c.worker_progress.entry(*id).or_default().finish(&report);
                    }
                    return *id;
                }
            }
            if !report.is_empty() {
                c.worker_progress.entry(row_id).or_default().finish(&report);
            }
            Row::Subagent {
                row_id,
                work_id: Some(key),
                status,
                subagent_type: role,
                summary_text: task,
                parent_tool_call_id: None,
                child_session_id: None,
                backgrounded: false,
                started_at: created_at,
            }
        }
        TurnText::User(text) => Row::UserInput {
            row_id,
            entity_id,
            text,
            can_edit: false,
            origin: "realUser".into(),
            created_at,
            attachments: vec![],
        },
        TurnText::Tool {
            key,
            name,
            args,
            output,
            status,
        } => Row::ToolCall {
            row_id,
            label: name.clone(),
            tool_name: name,
            status,
            input_text: args.to_string(),
            output_text: output,
            tool_call_id: Some(key),
            display: None,
            needs_read: false,
        },
        TurnText::Proposal { text, .. } => Row::AssistantText {
            row_id,
            entity_id: format!("godex-proposal-{row_id}"),
            text,
            state: "complete".into(),
            can_retry: false,
            created_at,
        },
        TurnText::Assistant(text) => Row::AssistantText {
            row_id,
            entity_id,
            text,
            state: "complete".into(),
            can_retry: false,
            created_at,
        },
    };
    c.rows.insert(row_id, row);
    c.total_count = c.rows.len() as u64;
    row_id
}

// 计划与最终答复是独立条目。按协议 ID 合并流式增量和最终全文，避免重复或覆盖。
pub(super) fn proposal(
    c: &mut ConversationState,
    id: &str,
    text: String,
    complete: bool,
) -> Option<u64> {
    let key = format!("godex-proposal-item-{id}");
    let previous = c.rows.iter().rev().find_map(|(row, value)| match value {
        Row::AssistantText { entity_id, .. } if entity_id == &key => Some(*row),
        _ => None,
    });
    let row = previous.unwrap_or_else(|| {
        if let Some((_, Row::AssistantText { state, .. })) = c.rows.iter_mut().next_back() {
            *state = "complete".into();
        }
        append_at(
            c,
            TurnText::Proposal {
                text: String::new(),
                actionable: false,
            },
            Some(crate::shared::local_time::now_ms()),
        )
    });
    if let Some(Row::AssistantText {
        entity_id,
        text: body,
        state,
        ..
    }) = c.rows.get_mut(&row)
    {
        *entity_id = key;
        if complete {
            if !text.trim().is_empty() {
                *body = text;
            }
            *state = "complete".into();
        } else {
            body.push_str(&text);
            *state = "streaming".into();
        }
        return (!body.trim().is_empty()).then_some(row);
    }
    None
}

pub(super) fn command(c: &mut ConversationState, row: TurnText) {
    if matches!(row, TurnText::Agent { .. }) {
        append(c, row);
        return;
    }
    let TurnText::Tool {
        key,
        name,
        mut args,
        status,
        output,
    } = row
    else {
        return;
    };
    if let Some(cmd) = args["command"].as_str() {
        args["command"] = json!(crate::shared::redact::scrub(cmd));
    }
    let output = crate::shared::redact::scrub(&output);
    for value in c.rows.values_mut().rev() {
        if let Row::ToolCall {
            tool_call_id,
            output_text,
            status: current,
            ..
        } = value
            && tool_call_id.as_ref() == Some(&key)
        {
            if current == "running" {
                *current = status;
                *output_text = output;
            }
            return;
        }
    }
    if let Some((_, Row::AssistantText { state, .. })) = c.rows.iter_mut().next_back() {
        *state = "complete".into();
    }
    append(
        c,
        TurnText::Tool {
            key,
            name,
            args,
            status,
            output,
        },
    );
}

#[cfg(test)]
#[test]
fn refresh_keeps_busy_threads_and_updates_idle_metadata() {
    use crate::app::test_support::RUNTIME_TEST_LOCK;
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = gpui::TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, _| {
        let thread = |time, title: &str| ThreadSummary {
            id: "t".into(),
            cwd: "test".into(),
            preview: title.into(),
            name: None,
            updated_at: time,
            parent_thread_id: None,
            thread_source: None,
            model_provider: "openai".into(),
        };
        s.merge_threads(vec![thread(1, "old")]);
        let id = local("t");
        s.merge_threads(vec![thread(2, "new")]);
        assert_eq!(s.native_threads.entries[&id].title, "new");
        s.native_threads.entries.get_mut(&id).unwrap().running = Some(Uuid::now_v7());
        s.merge_threads(vec![thread(3, "busy")]);
        assert_eq!(s.native_threads.entries[&id].updated, 2);
    });
}
