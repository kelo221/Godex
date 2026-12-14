use super::*;
use crate::composer::slash::{SlashAction, SlashCommand, SlashSource, classify_slash_command};
use godex_codex_bridge::ChatMode;

#[derive(Clone, Copy)]
pub(super) struct Selection {
    pub(super) plan: bool,
    approval: ChatMode,
    navigation: u64,
}

use crate::shared::{
    preferences::{PreferenceChange, PreferenceOwner, Preferences},
    settings::{NativeChoice, NativeModes},
};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ProposalTarget {
    sid: String,
    row: u64,
    navigation: u64,
    epoch: u64,
    approval: ChatMode,
}

impl Selection {
    pub(super) fn restore(modes: &NativeModes, ws: &str, sid: &str) -> Self {
        let Some(choice) = modes.get(ws).and_then(|m| m.get(sid)) else {
            return Self::default();
        };
        let approval = match choice.approval.as_str() {
            "auto" => ChatMode::AutoReview,
            "full" if !sid.is_empty() => ChatMode::FullAccess,
            _ => ChatMode::Ask,
        };
        Self {
            plan: choice.plan,
            approval,
            navigation: 0,
        }
    }

    pub(super) fn full_access(self) -> bool {
        !self.plan && self.approval == ChatMode::FullAccess
    }
}
impl Default for Selection {
    fn default() -> Self {
        Self {
            plan: false,
            approval: ChatMode::Ask,
            navigation: 0,
        }
    }
}

impl AppState {
    pub(crate) fn ensure_native_slash(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let Some(key) = self.active_ws_key() else {
            return;
        };
        let Some(path) = self.active_workspace_path() else {
            return;
        };
        let epoch = self.native_mode_epoch();
        let q = self.native_threads.slash.entry(key.clone()).or_default();
        if q.loading || (q.attempted && !refresh) {
            return;
        }
        // 原生会话不订阅 GCode。目录按工作区和账号隔离，发现失败时仍允许使用本地 /plan。
        q.start();
        let revision = q.revision;
        q.value = Some(vec![SlashCommand {
            name: "plan".into(),
            description: label(
                "Switch to Plan mode with an optional task",
                "进入规划模式，可附加任务",
            )
            .into(),
            input_hint: None,
            source: Some(SlashSource::Builtin),
        }]);
        let (tx, rx) = oneshot::channel();
        let _ = worker(async move {
            let result = async {
                let mut server = server().await?;
                let result = server.workspace_skills(&path, refresh).await;
                let _ = server.shutdown().await;
                result
            }
            .await;
            let _ = tx.send(result);
        });
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            let _ = this.update(cx, |s, cx| {
                if s.native_mode_epoch() != epoch {
                    return;
                }
                let Some(q) = s
                    .native_threads
                    .slash
                    .get_mut(&key)
                    .filter(|q| q.revision == revision && q.loading)
                else {
                    return;
                };
                if let Ok(Ok(skills)) = result {
                    let mut commands = q.value.take().unwrap_or_default();
                    commands.extend(
                        skills
                            .into_iter()
                            .filter(|(name, _)| !name.eq_ignore_ascii_case("plan"))
                            .map(|(name, description)| SlashCommand {
                                name,
                                description,
                                input_hint: None,
                                source: Some(SlashSource::Custom),
                            }),
                    );
                    q.finish(commands);
                } else {
                    q.fail(crate::composer::slash_catalog::SLASH_CATALOG_ERROR);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn native_mode_epoch(&self) -> u64 {
        self.native_threads.account_epoch
    }

    fn current_draft_mode(&self, choice: &Selection) -> bool {
        choice.navigation == self.navigation_generation
    }

    pub(super) fn take_native_draft_mode(&mut self, ws: &str, sid: &str) -> Selection {
        if self.active.is_some() {
            return Selection::default();
        }
        // agy 也会消耗当前草稿。不能将上一个草稿的完全访问权限留给下一次 Codex 对话。
        self.native_threads
            .drafts
            .remove(ws)
            .filter(|choice| !is_agy(sid) && self.current_draft_mode(choice))
            .unwrap_or_else(|| {
                if is_agy(sid) {
                    Selection::default()
                } else {
                    Selection::restore(&self.native_threads.modes, ws, "")
                }
            })
    }

    pub(crate) fn native_mode(&self) -> (bool, ChatMode) {
        let selection = match self.active.as_ref() {
            Some(id) => self.native_threads.entries.get(id).map(|e| e.mode),
            None => self
                .active_ws_key()
                .and_then(|ws| self.native_threads.drafts.get(&ws).copied())
                .filter(|choice| self.current_draft_mode(choice))
                .or_else(|| {
                    self.active_ws_key()
                        .map(|ws| Selection::restore(&self.native_threads.modes, &ws, ""))
                }),
        }
        .unwrap_or_default();
        (selection.plan, selection.approval)
    }

    pub(crate) fn set_native_mode(
        &mut self,
        plan: bool,
        approval: ChatMode,
        cx: &mut Context<Self>,
    ) {
        if !self.native_chat()
            || self.uses_agy()
            || self.is_read_only_view()
            || !matches!(
                approval,
                ChatMode::Ask | ChatMode::AutoReview | ChatMode::FullAccess
            )
        {
            return;
        }
        let choice = Selection {
            plan,
            approval,
            navigation: self.navigation_generation,
        };
        let Some(ws) = self.active_ws_key() else {
            return;
        };
        let stable = if let Some(id) = &self.active {
            let Some(entry) = self
                .native_threads
                .entries
                .get_mut(id)
                .filter(|e| e.ws == ws)
            else {
                return;
            };
            entry.mode = choice;
            entry.remote.as_ref().map(|_| id.clone())
        } else {
            self.native_threads.drafts.insert(ws.clone(), choice);
            None
        };
        self.remember_native_mode(&ws, stable.as_deref(), choice, cx);
        cx.notify();
    }

    pub(super) fn remember_native_mode(
        &mut self,
        ws: &str,
        sid: Option<&str>,
        selection: Selection,
        cx: &mut Context<Self>,
    ) {
        let choice = NativeChoice {
            plan: selection.plan,
            approval: match selection.approval {
                ChatMode::FullAccess => "full",
                ChatMode::AutoReview => "auto",
                _ => "ask",
            }
            .into(),
        };
        choice.record(&mut self.native_threads.modes, ws, sid);
        if cx.try_global::<PreferenceOwner>().is_some() {
            Preferences::enqueue(
                PreferenceChange::NativeMode(ws.into(), sid.map(str::to_owned), choice),
                cx,
            );
        }
    }

    pub(crate) fn proposal_target(&self, row: u64) -> Option<ProposalTarget> {
        let sid = self.active.as_ref()?;
        let e = self.native_threads.entries.get(sid)?;
        if !self.native_chat()
            || is_agy(sid)
            || self.is_read_only_view()
            || !e.mode.plan
            || e.proposal != Some(row)
            || e.loading
            || e.running.is_some()
            || e.question.is_some()
            || !e.followups.drafts.is_empty()
            || e.remote.is_none()
            || self.active_ws_key().as_ref() != Some(&e.ws)
            || !self.conversations.get(sid)?.pending_interactions.is_empty()
        {
            return None;
        }
        Some(ProposalTarget {
            sid: sid.clone(),
            row,
            navigation: self.navigation_generation,
            epoch: self.native_mode_epoch(),
            approval: e.mode.approval,
        })
    }

    pub(crate) fn decide_proposal(
        &mut self,
        target: &ProposalTarget,
        implement: bool,
        cx: &mut Context<Self>,
    ) {
        // 沿用 Codex 的同一线程提交语义。旧卡片、重复点击和未提交草稿都不能触发执行。
        if self.proposal_target(target.row).as_ref() != Some(target) {
            return;
        }
        if !implement {
            self.native_threads
                .entries
                .get_mut(&target.sid)
                .unwrap()
                .proposal = None;
            cx.notify();
            return;
        }
        let composer = self.composer.read(cx);
        if !composer.text().is_empty() || !composer.attachments().is_empty() {
            self.push_error(
                label(
                    "Save or clear your draft before implementing the plan.",
                    "请先保存或清空草稿，再执行计划。",
                )
                .into(),
            );
            cx.notify();
            return;
        }
        self.native_threads
            .entries
            .get_mut(&target.sid)
            .unwrap()
            .mode
            .plan = false;
        if self.send_native_with_delivery("Implement the plan.", vec![], None, cx) {
            self.set_native_mode(false, target.approval, cx);
        } else {
            self.native_threads
                .entries
                .get_mut(&target.sid)
                .unwrap()
                .mode
                .plan = true;
        }
    }

    pub(super) fn native_request_mode(&self) -> ChatMode {
        if self.uses_agy() {
            return ChatMode::Plan;
        }
        match self.native_mode() {
            (true, _) => ChatMode::Plan,
            (false, approval) => approval,
        }
    }

    pub(super) fn native_plan_shortcut(
        &mut self,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Result<Option<String>, &'static str> {
        if !text.starts_with('/') {
            return Ok(None);
        }
        // 旧版命令由 GCode 解析。原生会话必须显式处理 /plan，不能把命令当成普通提示发送。
        if !self.uses_agy()
            && let SlashAction::Plan(task) = classify_slash_command(text)
        {
            self.set_native_mode(true, self.native_mode().1, cx);
            if self.native_request_mode() == ChatMode::Plan {
                return Ok(Some(task));
            }
        }
        // 仅将当前工作区目录中的已启用技能转为 Codex 原生显式引用。
        let mut parts = text[1..].splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or_default();
        if !self.uses_agy()
            && let Some(skill) = self.active_slash_commands().and_then(|commands| {
                commands.iter().find(|c| {
                    c.source == Some(SlashSource::Custom) && c.name.eq_ignore_ascii_case(name)
                })
            })
        {
            let rest = parts.next().unwrap_or("").trim_start();
            return Ok(Some(
                format!("${} {rest}", skill.name).trim_end().to_owned(),
            ));
        }
        Err(label(
            "That command is unavailable in this chat. Your draft was kept.",
            "此会话不支持该命令，已保留草稿。",
        ))
    }
}
