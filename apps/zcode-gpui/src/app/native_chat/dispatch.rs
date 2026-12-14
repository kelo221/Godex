use super::*;
use godex_codex_bridge::agy;

pub(in crate::app) fn worker(future: impl Future<Output = ()> + Send + 'static) -> io::Result<()> {
    std::thread::Builder::new()
        .name("godex-thread".to_owned())
        .spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                rt.block_on(future);
            }
        })?;
    Ok(())
}

pub(super) async fn server() -> io::Result<Server> {
    let bundle = std::env::current_exe()?
        .parent()
        .ok_or_else(|| io::Error::other("Missing executable directory"))?
        .join("codex");
    Server::start(&bundle, &crate::app::settings_godex::data_dir()?).await
}

const AGY_PREFIX: &str = "godex-agy:";
pub(super) fn agent_started(c: &mut ConversationState, model: String, task: String) -> u64 {
    let row_id = c.rows.keys().next_back().copied().unwrap_or_default() + 1;
    if let Some((_, Row::AssistantText { state, .. })) = c.rows.iter_mut().next_back() {
        *state = "complete".into();
    }
    c.rows.insert(
        row_id,
        Row::Subagent {
            row_id,
            subagent_type: model,
            status: "running".into(),
            summary_text: task,
            parent_tool_call_id: None,
            child_session_id: None,
            work_id: None,
            backgrounded: false,
            started_at: Some(now() as u64 * 1000),
        },
    );
    c.total_count = c.rows.len() as u64;
    row_id
}
pub(super) fn explorer_finished(c: &mut ConversationState, id: u64, verdict: &str) {
    if let Some(Row::Subagent { status, .. }) = c.rows.get_mut(&id) {
        *status = verdict.into();
    }
}

pub(super) fn delegate_finished(c: &mut ConversationState, verdict: &str) {
    for row in c.rows.values_mut().rev() {
        match row {
            Row::UserInput { .. } => break,
            Row::Subagent {
                status,
                subagent_type,
                ..
            } if subagent_type.starts_with("Antigravity · ") => {
                if status == "running" {
                    *status = verdict.into();
                }
                break;
            }
            _ => {}
        }
    }
}
pub(in crate::app) fn is_agy(sid: &str) -> bool {
    sid.starts_with(AGY_PREFIX)
}
pub(super) fn agy_id(remote: &str) -> String {
    format!("{AGY_PREFIX}{remote}")
}

/// Snapshot at admission. A later model change cannot reroute an in-flight turn.
pub(super) enum Route {
    Codex {
        delegate: Option<String>,
        explorer: Option<crate::app::native_models::ExplorerCatalog>,
    },
    Agy,
}

impl AppState {
    pub(super) fn native_route(&self) -> Result<Route, &'static str> {
        let agy = &self.native.agy;
        if self.uses_agy() {
            return Ok(Route::Agy);
        }
        let explorer = (!self.profiles.mutation_pending && !self.profiles.uncertain).then(|| {
            let mut catalog = self.native.explorer_catalog();
            catalog.providers = self.profiles.models.clone();
            catalog
        });
        let delegate = if agy.delegate {
            Some(
                agy.model()
                    .ok_or_else(|| {
                        label(
                            "Wait for Antigravity or disable delegation.",
                            "请等待 Antigravity 就绪或关闭委派。",
                        )
                    })?
                    .to_owned(),
            )
        } else {
            None
        };
        Ok(Route::Codex { delegate, explorer })
    }
}

impl Route {
    pub(super) fn choice(&self, s: &AppState) -> Result<(String, Option<String>), &'static str> {
        match self {
            Self::Agy => s
                .native
                .agy
                .model()
                .map(|m| (m.to_owned(), None))
                .ok_or_else(|| {
                    label(
                        "Refresh Antigravity and choose an available model in Model settings.",
                        "请在模型设置中刷新 Antigravity 并选择可用模型。",
                    )
                }),
            Self::Codex { .. } => s
                .native
                .selected()
                .map(|(m, e)| (m.to_owned(), e.map(str::to_owned)))
                .ok_or_else(|| {
                    label(
                        "Sign in to ChatGPT and select a Codex model in Model settings.",
                        "请在模型设置中登录 ChatGPT 并选择 Codex 模型。",
                    )
                }),
        }
    }

    pub(super) fn session_id(&self, id: &str) -> String {
        match self {
            Self::Agy => agy_id(id),
            Self::Codex { .. } => local(id),
        }
    }

    pub(super) async fn run(
        self,
        req: TextTurn,
        emit: impl FnMut(TextEvent),
        stop: oneshot::Receiver<()>,
        followups: tokio::sync::mpsc::UnboundedReceiver<godex_codex_bridge::Followup>,
        tools: godex_codex_bridge::DesktopTools,
        media: Vec<std::path::PathBuf>,
    ) -> io::Result<()> {
        match self {
            Self::Agy => agy::text_turn(req, emit, stop).await,
            Self::Codex { delegate, explorer } => {
                let profile = match explorer {
                    Some(catalog) => catalog.saved().await,
                    None => None,
                };
                let mut server = server().await?;
                server.set_followups(followups);
                server.set_media(media);
                let mut tools = tools;
                if tools.search || tools.diagnostics {
                    let present = match godex_codex_bridge::SearchIndex::path() {
                        Ok(path) => tokio::fs::metadata(path).await.is_ok_and(|m| m.is_file()),
                        Err(_) => false,
                    };
                    tools.search &= present;
                    tools.diagnostics &= present;
                }
                server.set_desktop_tools(tools);
                if let Some((explore, named)) = profile {
                    server.set_named_profiles(named);
                    if let Some(profile) = explore {
                        server.set_explorer(profile);
                    }
                }
                let result = server.text_turn_with_agy(req, emit, stop, delegate).await;
                let _ = server.shutdown().await;
                result
            }
        }
    }
}

pub(super) fn delta(c: &mut ConversationState, delta: String) {
    if let Some((
        _,
        Row::AssistantText {
            text,
            state,
            entity_id,
            ..
        },
    )) = c.rows.iter_mut().next_back()
        && !entity_id.starts_with("godex-proposal-")
        && state == "streaming"
    {
        text.push_str(&delta);
    } else {
        append(c, TurnText::Assistant(delta));
        if let Some((_, Row::AssistantText { state, .. })) = c.rows.iter_mut().next_back() {
            *state = "streaming".into();
        }
    }
}

impl AppState {
    pub(super) fn native_desktop_tools(&self, cx: &gpui::App) -> godex_codex_bridge::DesktopTools {
        let enabled = self.native_chat() && !self.uses_agy();
        godex_codex_bridge::DesktopTools {
            review: enabled
                && (self.active.is_none() || self.task_board().is_some_and(|b| b.verification)),
            extra: if enabled {
                capabilities::catalog()
            } else {
                &[]
            },
            diagnostics: enabled && capabilities::diagnostics_enabled(cx),
            voice: enabled && self.voice.is_some() && crate::voice::settings(cx).enabled,
            search: enabled
                && cx
                    .try_global::<crate::shared::preferences::PreferenceOwner>()
                    .is_none_or(|owner| owner.0.read(cx).snapshot.code_search()),
        }
    }

    pub(super) fn native_desktop_call(
        &mut self,
        sid: &str,
        call: godex_codex_bridge::DesktopCall,
        cx: &mut Context<Self>,
    ) {
        if self.phone_client.enabled || is_agy(sid) {
            return;
        }
        let Some(c) = self.conversations.get_mut(sid) else {
            return;
        };
        if let Some((_, Row::AssistantText { state, .. })) = c.rows.iter_mut().next_back() {
            *state = "complete".into();
        }
        append(
            c,
            TurnText::Tool {
                key: call.key.clone(),
                name: call.name.clone(),
                args: call.args.clone(),
                output: String::new(),
                status: "running".into(),
            },
        );
        if call.name == "Speak" {
            if call.args["kind"] == "done"
                && self
                    .native_threads
                    .entries
                    .get(sid)
                    .is_some_and(|e| e.review.awaiting_review())
            {
                let _ = call.reply.send((
                    false,
                    "Verify the checklist before announcing completion.".into(),
                ));
                return;
            }
            let result = self.admit_speech(
                sid,
                call.args["message"].as_str().unwrap_or_default(),
                call.args["kind"].as_str().unwrap_or_default(),
                cx,
            );
            let line = match result {
                Ok(()) => json!({"spoken":true}),
                Err(reason) => json!({"spoken":false,"reason":reason.as_str()}),
            };
            let _ = call.reply.send((result.is_ok(), line.to_string()));
            return;
        }
        let mut call = call;
        if call.name == "Diagnostics" {
            if !capabilities::diagnostics_enabled(cx) {
                let _ = call.reply.send((false, "Diagnostics disabled.".into()));
                return;
            }
            if self
                .native_threads
                .entries
                .get(sid)
                .is_some_and(|e| e.full_access_at_start && e.mode.full_access())
            {
                call.name = "ProjectDiagnostics".into();
            }
        } else if !matches!(call.name.as_str(), "FindFiles" | "SearchCode") {
            self.capability_call(sid, call, cx);
            return;
        }
        // 运行时重新读取设置，已保存的工具声明不能覆盖用户刚刚关闭的搜索开关。
        if matches!(call.name.as_str(), "FindFiles" | "SearchCode")
            && !cx
                .try_global::<crate::shared::preferences::PreferenceOwner>()
                .is_none_or(|owner| owner.0.read(cx).snapshot.code_search())
        {
            let _ = call.reply.send((false, "Code search disabled.".into()));
            return;
        }
        let path = call.workspace.clone();
        let indexes = &mut self.native_threads.indexes;
        indexes.retain(|_, tx| !tx.is_closed());
        if !indexes.contains_key(&path) {
            let (tx, rx) = tokio::sync::mpsc::channel(32);
            if worker(godex_codex_bridge::SearchIndex::serve(path.clone(), rx)).is_err() {
                return;
            }
            indexes.insert(path.clone(), tx);
        }
        if let Err(error) = indexes[&path].try_send(call) {
            let _ = error
                .into_inner()
                .reply
                .send((false, "FFF worker unavailable or busy.".into()));
        }
    }
}

pub(super) fn finish_tool(c: &mut ConversationState, key: Option<&str>, verdict: &str) {
    for row in c.rows.values_mut().rev() {
        if let Row::ToolCall {
            tool_call_id,
            tool_name,
            status,
            ..
        } = row
            && (matches!(
                tool_name.as_str(),
                "Speak"
                    | "FindFiles"
                    | "SearchCode"
                    | "Bash"
                    | "Edit"
                    | "Edit AGENTS.md"
                    | "MCP tool"
                    | "View image"
                    | "Web search"
                    | "Compact context"
                    | "Wait"
                    | "Generate image"
            ) || capabilities::catalog()
                .iter()
                .any(|t| t["name"] == tool_name.as_str()))
            && status == "running"
            && (key.is_none() || tool_call_id.as_deref() == key)
        {
            *status = verdict.into();
            if key.is_some() {
                break;
            }
        }
    }
}
