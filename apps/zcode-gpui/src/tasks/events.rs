use super::storage::{Key, Writer, load};
use super::{Action, Board, Step, StepStatus, Update};
use crate::app::store::AppState;
use crate::conversation::turn_meta::PlanItem;
use crate::shared::i18n::label;
use gpui::Context;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[derive(Default)]
pub(crate) struct Tracker {
    writer: Option<Writer>,
    boards: HashMap<Key, Board>,
    loading: HashMap<Key, Vec<Update>>,
    failed: HashSet<Key>,
    empty: Board,
}

impl Tracker {
    pub(crate) fn at(root: PathBuf) -> std::io::Result<Self> {
        Ok(Self {
            writer: Some(Writer::new(root.join("tasks-v1"))?),
            ..Default::default()
        })
    }
}

fn steps(items: &[PlanItem]) -> Vec<Step> {
    items
        .iter()
        .map(|item| Step {
            step: item.content.clone(),
            status: match item.status.as_str() {
                "completed" => StepStatus::Completed,
                "inProgress" | "in_progress" => StepStatus::InProgress,
                _ => StepStatus::Pending,
            },
        })
        .collect()
}

impl AppState {
    pub(crate) fn init_tasks(&mut self) {
        match crate::app::settings_godex::data_dir().and_then(Tracker::at) {
            Ok(tracker) => self.tasks = tracker,
            Err(_) => self.push_error(
                label(
                    "Task storage unavailable. Changes last only in this window.",
                    "任务存储不可用。更改仅在此窗口有效。",
                )
                .into(),
            ),
        }
    }
    fn task_key(&self) -> Option<Key> {
        if self.phone_client.enabled || self.viewing_child.is_some() || self.draft {
            return None;
        }
        Some(Key::new(&self.active_ws_key()?, self.active.as_deref()?))
    }

    pub(crate) fn task_board(&self) -> Option<&Board> {
        let key = self.task_key()?;
        if self.tasks.loading.contains_key(&key) || self.tasks.failed.contains(&key) {
            return None;
        }
        self.tasks
            .boards
            .get(&key)
            .or_else(|| self.tasks.writer.is_none().then_some(&self.tasks.empty))
    }

    pub(crate) fn edit_tasks(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some(key) = self.task_key() else { return };
        if self.task_board().is_none() {
            return;
        }
        self.tasks
            .boards
            .entry(key.clone())
            .or_default()
            .edit(action);
        self.save_tasks(key, cx);
        cx.notify();
    }

    fn save_tasks(&mut self, key: Key, cx: &mut Context<Self>) {
        let Some(writer) = &self.tasks.writer else {
            return;
        };
        let board = self.tasks.boards[&key].clone();
        let rx = writer.enqueue(key, board);
        cx.spawn(async move |this, cx| {
            if !matches!(rx.await, Ok(Ok(()))) {
                let _ = this.update(cx, |state, cx| {
                    state.push_error(
                        label(
                            "Could not save tasks. Your changes are still in this window.",
                            "任务保存失败。更改仍保留在此窗口中。",
                        )
                        .into(),
                    );
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn open_tasks(&mut self, ws: &str, sid: &str, cx: &mut Context<Self>) {
        if self.phone_client.enabled || self.tasks.writer.is_none() {
            return;
        }
        let key = Key::new(ws, sid);
        if self.tasks.boards.contains_key(&key)
            || self.tasks.loading.contains_key(&key)
            || self.tasks.failed.contains(&key)
        {
            return;
        }
        let root = self.tasks.writer.as_ref().unwrap().root.clone();
        self.tasks.loading.insert(key.clone(), Vec::new());
        let task = cx.background_executor().spawn(async move {
            let board = load(&root, &key);
            (key, board)
        });
        cx.spawn(async move |this, cx| {
            let (key, result) = task.await;
            let _ = this.update(cx, |state, cx| {
                let Some(updates) = state.tasks.loading.remove(&key) else {
                    return;
                };
                if let Ok(mut board) = result {
                    let original = board.clone();
                    for update in updates {
                        board.update(&update)
                    }
                    let changed = board != original;
                    state.tasks.boards.insert(key.clone(), board);
                    if changed {
                        state.save_tasks(key, cx)
                    }
                } else {
                    state.tasks.failed.insert(key);
                    state.push_error(
                        label(
                            "Could not load tasks. The saved file was left untouched.",
                            "无法读取任务。已保留原始文件。",
                        )
                        .into(),
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn observe_tasks(&mut self, key: Key, updates: Vec<Update>, cx: &mut Context<Self>) {
        if updates.is_empty() || self.tasks.failed.contains(&key) {
            return;
        }
        if let Some(pending) = self.tasks.loading.get_mut(&key) {
            pending.extend(updates);
            return;
        }
        let board = self.tasks.boards.entry(key.clone()).or_default();
        let before = board.clone();
        for update in updates {
            board.update(&update)
        }
        if *board != before {
            self.save_tasks(key, cx)
        }
    }

    /// Called only after the V4 router accepts a frame and advances its cursor.
    pub(crate) fn task_frame(
        &mut self,
        ws: &str,
        sid: &str,
        payload: &Value,
        was_running: bool,
        cx: &mut Context<Self>,
    ) {
        if self.phone_client.enabled {
            return;
        }
        self.open_tasks(ws, sid, cx);
        let Some(c) = self.conversations.get(sid) else {
            return;
        };
        let snapshot = payload.get("snapshot").is_some();
        let running = c.phase_running();
        let patched = |field: &str| {
            snapshot
                || payload["deltas"]
                    .as_array()
                    .is_some_and(|ds| ds.iter().any(|d| d["patch"].get(field).is_some()))
        };
        if !patched("plan") && !patched("subagents") && was_running == running {
            return;
        }
        let mut updates = Vec::new();
        if patched("plan")
            && let Some(plan) = &c.plan
        {
            updates.push(Update {
                steps: steps(&plan.items),
                timestamp: plan.updated_at,
                ..Default::default()
            });
        }
        if patched("subagents")
            && let Some(agents) = &c.subagents
        {
            for agent in &agents.running {
                let owner = if agent.title.trim().is_empty() {
                    &agent.subagent_type
                } else {
                    &agent.title
                };
                if !agent.todos.is_empty() {
                    updates.push(Update {
                        steps: steps(&agent.todos),
                        child: Some((agent.child_session_id.clone(), owner.clone())),
                        ..Default::default()
                    });
                }
            }
        }
        if was_running != running || snapshot {
            updates.push(Update {
                verification: self.native_review_supported(sid),
                started: running,
                ended: !running,
                ..Default::default()
            });
        }
        self.observe_tasks(Key::new(ws, sid), updates, cx);
    }

    pub(crate) fn attach_task_context(
        &mut self,
        ws: &str,
        sid: &str,
        payload: &mut Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.phone_client.enabled || self.viewing_child.is_some() {
            return true;
        }
        self.open_tasks(ws, sid, cx);
        let key = Key::new(ws, sid);
        if self.tasks.loading.contains_key(&key) {
            self.push_error(
                label(
                    "Tasks are still loading. Your draft is ready to send again.",
                    "任务仍在加载，草稿已保留，请重新发送。",
                )
                .into(),
            );
            return false;
        }
        if let Some(board) = self.tasks.boards.get(&key) {
            board.attach(payload)
        }
        true
    }
}

impl AppState {
    pub(crate) fn desktop_todos(
        &mut self,
        ws: &str,
        sid: &str,
        steps: Vec<Step>,
        cx: &mut Context<Self>,
    ) -> Result<Value, &'static str> {
        let key = Key::new(ws, sid);
        if self.tasks.failed.contains(&key) || self.tasks.loading.contains_key(&key) {
            return Err("Task board unavailable or loading.");
        }
        // 后台会话不能通过当前选中的面板写入，沿用计划合并路径以保留手动覆盖。
        if !steps.is_empty() {
            self.observe_tasks(
                key.clone(),
                vec![Update {
                    steps,
                    ..Default::default()
                }],
                cx,
            );
            cx.notify();
        }
        let board = self.tasks.boards.get(&key).unwrap_or(&self.tasks.empty);
        Ok(
            serde_json::json!({"todos":board.items.iter().map(|t|serde_json::json!({"id":t.id,"content":t.text,"owner":t.owner,"requiresReview":t.requires_review(),"verifiedBy":t.proof,"status":if t.done {"completed"} else if t.awaiting {"needs_check"} else if t.active {"in_progress"} else {"pending"}})).collect::<Vec<_>>()}),
        )
    }
}

impl AppState {
    pub(crate) fn has_review_board(&self, ws: &str, sid: &str) -> bool {
        self.tasks
            .boards
            .get(&Key::new(ws, sid))
            .is_some_and(|b| b.verification)
    }

    pub(crate) fn commit_review(
        &mut self,
        ws: &str,
        sid: &str,
        proof: &std::collections::BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = Key::new(ws, sid);
        if self.tasks.failed.contains(&key) || self.tasks.loading.contains_key(&key) {
            return false;
        }
        if !self
            .tasks
            .boards
            .get_mut(&key)
            .is_some_and(|b| b.verify(proof))
        {
            return false;
        }
        self.save_tasks(key, cx);
        cx.notify();
        true
    }
}
