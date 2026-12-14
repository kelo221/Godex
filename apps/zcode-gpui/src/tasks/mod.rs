//! Godex-owned thread checklist. Backend plans supply observations, the user
//! controls local overrides. Omission, compaction and disconnection never mean done.
use godex_codex_bridge::{PlanStep as Step, StepStatus};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
mod events;
mod storage;
pub(crate) use events::Tracker;
#[cfg(test)]
use std::fs;
#[cfg(test)]
use storage::{Key, load, save};
#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Task {
    pub id: String,
    pub text: String,
    pub done: bool,
    pub active: bool,
    #[serde(default)]
    pub awaiting: bool,
    #[serde(default)]
    pub proof: Option<String>,
    pub owner: Option<String>,
    override_status: bool,
    origin: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Board {
    pub items: Vec<Task>,
    pub collapsed: bool,
    pub needs_review: bool,
    #[serde(default)]
    pub verification: bool,
    removed: BTreeSet<String>,
    updated_at: i64,
}

impl Default for Board {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            collapsed: true,
            needs_review: false,
            verification: false,
            removed: BTreeSet::new(),
            updated_at: 0,
        }
    }
}

pub(crate) enum Action {
    TogglePanel,
    Add(String),
    Edit(String, String),
    Remove(String),
    Move(String, i32),
    Toggle(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Update {
    verification: bool,
    steps: Vec<Step>,
    child: Option<(String, String)>,
    timestamp: i64,
    ended: bool,
    started: bool,
}

fn hash(parts: &[&str]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update((part.len() as u64).to_le_bytes());
        digest.update(part.as_bytes());
    }
    digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn normalized(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Board {
    // 原生 TodoWrite、手动编辑和核验都写入同一看板；只在渲染时投影，不回写旧会话计划。
    pub(crate) fn review_plan(&self) -> Option<crate::conversation::turn_meta::PlanState> {
        use crate::conversation::turn_meta::{PlanItem, PlanState};
        if self.items.is_empty() {
            return None;
        }
        Some(PlanState {
            updated_at: self.updated_at,
            items: self
                .items
                .iter()
                .map(|t| PlanItem {
                    id: t.id.clone(),
                    content: t.text.clone(),
                    status: if t.done {
                        "completed"
                    } else if t.awaiting {
                        "needs_check"
                    } else if t.active {
                        "inProgress"
                    } else {
                        "pending"
                    }
                    .into(),
                })
                .collect(),
        })
    }

    fn edit(&mut self, action: Action) {
        let index = |id: &str| self.items.iter().position(|t| t.id == id);
        match action {
            Action::TogglePanel => self.collapsed = !self.collapsed,
            Action::Add(text) if !text.trim().is_empty() => {
                self.items.push(Task {
                    id: uuid::Uuid::now_v7().to_string(),
                    text: text.trim().into(),
                    done: false,
                    active: false,
                    awaiting: false,
                    proof: None,
                    owner: None,
                    override_status: false,
                    origin: None,
                });
            }
            Action::Edit(id, text) if !text.trim().is_empty() => {
                if let Some(i) = index(&id) {
                    let task = &mut self.items[i];
                    if task.text != text.trim() {
                        if task.proof.take().is_some() {
                            task.done = false;
                        }
                        task.awaiting = false;
                        task.text = text.trim().into();
                    }
                }
            }
            Action::Remove(id) => {
                if let Some(i) = index(&id)
                    && let Some(source) = self.items.remove(i).origin
                {
                    self.removed.insert(source);
                }
            }
            Action::Move(id, offset) => {
                if let Some(i) = index(&id) {
                    let j = i
                        .saturating_add_signed(offset as isize)
                        .min(self.items.len() - 1);
                    self.items.swap(i, j);
                }
            }
            Action::Toggle(id) => {
                if let Some(i) = index(&id) {
                    let task = &mut self.items[i];
                    task.done = !task.done;
                    task.override_status = true;
                    task.proof = None;
                    task.awaiting = false;
                    task.active = false;
                }
            }
            _ => {}
        }
        self.needs_review &= self.items.iter().any(|t| !t.done);
    }

    fn verify(&mut self, proof: &std::collections::BTreeMap<String, String>) -> bool {
        let open = self
            .items
            .iter()
            .filter(|t| !t.done && t.owner.is_none() && t.origin.is_some());
        if proof.is_empty()
            || open.clone().count() != proof.len()
            || open
                .clone()
                .any(|t| t.override_status || !t.awaiting || !proof.contains_key(&t.id))
        {
            return false;
        }
        for task in &mut self.items {
            if let Some(note) = proof.get(&task.id) {
                task.proof = Some(note.clone());
                task.done = true;
                task.active = false;
                task.awaiting = false;
            }
        }
        true
    }

    fn update(&mut self, update: &Update) {
        self.verification |= update.verification;
        if update.started {
            self.needs_review = false
        }
        if update.ended {
            for item in &mut self.items {
                item.active = false;
            }
        }
        let stale =
            update.child.is_none() && update.timestamp > 0 && update.timestamp < self.updated_at;
        if !stale {
            if update.child.is_none() {
                self.updated_at = self.updated_at.max(update.timestamp)
            }
            for step in &update.steps {
                let text = normalized(&step.step);
                if text.is_empty() {
                    continue;
                }
                // V4 may generate positional IDs, and Codex provides none. Match a
                // normalized description within its owner across reorders/replays.
                let owner = update
                    .child
                    .as_ref()
                    .map(|(id, _)| id.as_str())
                    .unwrap_or_default();
                let origin = hash(&[owner, &text]);
                if self.removed.contains(&origin) {
                    continue;
                }
                let existing = self
                    .items
                    .iter()
                    .position(|t| t.origin.as_ref() == Some(&origin))
                    .or_else(|| {
                        self.items.iter().position(|t| {
                            t.origin.is_none() && owner.is_empty() && normalized(&t.text) == text
                        })
                    });
                let i = existing.unwrap_or_else(|| {
                    self.items.push(Task {
                        id: origin.clone(),
                        text,
                        done: false,
                        active: false,
                        awaiting: false,
                        proof: None,
                        owner: update.child.as_ref().map(|(_, name)| name.clone()),
                        override_status: false,
                        origin: None,
                    });
                    self.items.len() - 1
                });
                let task = &mut self.items[i];
                task.origin = Some(origin);
                if !task.override_status && !task.done {
                    // 已报告完成的步骤先等待本轮核验，不能将模型状态直接作为验证结果。
                    task.awaiting = self.verification
                        && update.child.is_none()
                        && step.status == StepStatus::Completed;
                    task.done = !task.awaiting && step.status == StepStatus::Completed;
                    task.active = !update.ended && step.status == StepStatus::InProgress;
                }
            }
        }
        self.needs_review =
            (self.needs_review || update.ended) && self.items.iter().any(|t| !t.done);
    }

    /// The V4 context contract keeps UI data separate from user-authored text.
    /// No commands, roles, instructions or synthetic turns are emitted here.
    fn attach(&self, payload: &mut Value) {
        let Some(state) = self.remaining_state() else {
            return;
        };
        let snapshot = json!({"path":"/godex/tasks.html","state":state});
        Self::append_snapshot(payload, snapshot);
    }

    pub(crate) fn native_context(&self) -> Option<String> {
        self.remaining_state().map(|state| state.to_string())
    }

    fn remaining_state(&self) -> Option<Value> {
        let open = self.items.iter().filter(|t| !t.done);
        let count = open.clone().count();
        if count == 0 {
            return None;
        }
        let mut remaining = Vec::new();
        let mut bytes = 0;
        for task in open {
            let item = json!({"task":task.text.chars().take(640).collect::<String>(),
                "assignedTo":task.owner.as_ref().map(|s|s.chars().take(120).collect::<String>())});
            bytes += item.to_string().len() + 1;
            if bytes > 15_000 {
                break;
            }
            remaining.push(item);
        }
        Some(json!({"openCount":count,"remaining":remaining,"reviewBeforeCompletion":true}))
    }

    fn append_snapshot(payload: &mut Value, snapshot: Value) {
        let Some(entries) = payload.as_object_mut().and_then(|o| {
            o.entry("genUiContext")
                .or_insert_with(|| json!([]))
                .as_array_mut()
        }) else {
            return;
        };
        if let Some(item) = entries.iter_mut().find(|e| e["path"] == snapshot["path"]) {
            *item = snapshot;
        } else if entries.len() < 100
            && serde_json::to_vec(entries)
                .is_ok_and(|v| v.len() + snapshot.to_string().len() < 65536)
        {
            entries.push(snapshot)
        }
    }
}

impl Task {
    fn requires_review(&self) -> bool {
        !self.done && self.owner.is_none() && self.origin.is_some()
    }
}
