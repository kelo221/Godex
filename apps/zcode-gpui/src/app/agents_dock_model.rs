//! A transient projection of the existing live conversation and paged directories.
//! Only the open detail and collapsed section belong to this window.
use crate::app::store::AppState;
use crate::conversation::subagent_directory::DirectoryAgent;
use crate::conversation::subagent_stop::SubagentStop;
use crate::conversation::turn_meta::PlanItem;
use crate::review::nested_rows;
use crate::shared::i18n::label;

#[derive(Default)]
pub(crate) struct AgentDock {
    owner: Option<(String, String)>,
    pub(super) selected: Option<(String, String)>,
    pub(super) completed: bool,
}

impl AgentDock {
    pub(super) fn sync(&mut self, workspace: &str, root: &str) {
        if !self
            .owner
            .as_ref()
            .is_some_and(|(ws, sid)| ws == workspace && sid == root)
        {
            *self = Self {
                owner: Some((workspace.to_owned(), root.to_owned())),
                ..Default::default()
            };
        }
    }

    pub(super) fn back(&mut self) {
        if let Some((parent, _)) = self.selected.take()
            && let Some((_, root)) = &self.owner
            && parent != *root
        {
            self.selected = Some((root.clone(), parent));
        }
    }
}

#[derive(Default)]
pub(super) struct Agent {
    pub parent: String,
    pub child: String,
    pub role: String,
    pub title: String,
    pub summary: Option<String>,
    pub status: String,
    pub actual: Option<String>,
    pub selected: Option<String>,
    pub effort: Option<String>,
    pub todos: Vec<PlanItem>,
    pub stop: Option<SubagentStop>,
    pub children: Vec<Self>,
    pub native_row: Option<u64>,
}

impl Agent {
    fn from_directory(parent: &str, entry: &DirectoryAgent) -> Self {
        Self {
            parent: parent.to_owned(),
            child: entry.child_session_id.clone(),
            role: entry.subagent_type.clone(),
            title: entry.title.clone(),
            status: entry.status.clone(),
            summary: entry.summary.clone(),
            ..Default::default()
        }
    }

    fn add_metadata(&mut self, state: &AppState, workspace: &str) {
        // A parent model or the user's current profile could differ from the
        // actual child configuration. Only read an owner-matched child mirror.
        if let Some((owner, parent)) = state.child_owner.get(&self.child)
            && owner == workspace
            && *parent == self.parent
            && let Some(child) = state.conversations.get(&self.child)
        {
            let config = &child.config;
            if !config.model.trim().is_empty() {
                self.selected = Some(if config.provider.trim().is_empty() {
                    config.model.clone()
                } else {
                    format!("{}/{}", config.provider, config.model)
                });
            }
            if !config.thought.trim().is_empty() {
                self.effort = Some(config.thought.clone());
            }
        }
    }

    pub(super) fn live(&self) -> bool {
        matches!(self.status.as_str(), "running" | "waiting" | "blocked")
    }

    pub(super) fn failed(&self) -> bool {
        matches!(self.status.as_str(), "failed" | "error")
    }
    pub(super) fn in_history(&self) -> bool {
        // 原生会话会重放每次失败，沿用旧目录的置顶策略会挤掉当前任务。
        if self.native_row.is_some() {
            !self.live()
        } else {
            self.routine()
        }
    }
    pub(super) fn routine(&self) -> bool {
        matches!(self.status.as_str(), "success" | "completed" | "cancelled")
            && self.children.iter().all(Self::routine)
    }

    pub(super) fn status_label(&self) -> &str {
        match self.status.as_str() {
            "success" | "completed" => label("Completed", "已完成"),
            "running" => label("Running", "运行中"),
            "waiting" => label("Waiting", "等待中"),
            "blocked" => label("Blocked", "已阻塞"),
            "cancelled" => label("Cancelled", "已取消"),
            "failed" | "error" => label("Failed", "失败"),
            "lost" => label("Disconnected", "已断开"),
            other => other,
        }
    }
}

// 原生会话只有主线程中的任务行，不能按任务文本去重或向旧后端查询子会话。
pub(super) fn native_agents(
    root: &str,
    c: &crate::conversation::model::ConversationState,
) -> Vec<Agent> {
    c.rows
        .values()
        .rev()
        .filter_map(|row| {
            let crate::conversation::model::Row::Subagent {
                row_id,
                subagent_type,
                status,
                summary_text,
                ..
            } = row
            else {
                return None;
            };
            Some(Agent {
                parent: root.into(),
                child: format!("native-{row_id}"),
                native_row: Some(*row_id),
                role: subagent_type.clone(),
                title: subagent_type.clone(),
                summary: (!summary_text.is_empty()).then(|| summary_text.clone()),
                status: status.clone(),
                ..Default::default()
            })
        })
        .collect()
}

pub(super) fn project(state: &AppState, workspace: &str, root: &str) -> Vec<Agent> {
    if crate::app::native_chat::is_native_id(root) {
        if state.active.as_deref() != Some(root)
            || state.active_ws_key().as_deref() != Some(workspace)
        {
            return vec![];
        }
        return state
            .conversations
            .get(root)
            .map(|c| native_agents(root, c))
            .unwrap_or_default();
    }
    let Some(ws) = state.ws(workspace) else {
        return vec![];
    };
    let mut running = state
        .conversations
        .get(root)
        .map(|c| c.running_subagents())
        .unwrap_or_default();
    running.sort_by_key(|agent| agent.started_at);
    let mut agents = running
        .into_iter()
        .map(|live| Agent {
            parent: root.to_owned(),
            stop: live.stop_target(),
            child: live.child_session_id,
            role: live.subagent_type,
            title: live.title,
            summary: live.summary,
            status: live.status,
            actual: live.model,
            todos: live.todos,
            ..Default::default()
        })
        .collect::<Vec<_>>();
    if let Some(directory) = ws.subagent_directories.get(root) {
        for item in &directory.items {
            if !agents.iter().any(|a| a.child == item.child_session_id) {
                agents.push(Agent::from_directory(root, item));
            }
        }
    }
    for agent in &mut agents {
        agent.add_metadata(state, workspace);
        if let Some(cache) = ws.subagent_directories.get(&agent.child) {
            for entry in nested_rows(&cache.running, &cache.items) {
                let mut nested = Agent::from_directory(&agent.child, &entry);
                nested.add_metadata(state, workspace);
                agent.children.push(nested);
            }
        }
    }
    agents
}
