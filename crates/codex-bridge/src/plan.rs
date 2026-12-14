//! Native task progress. Only accept notifications for the currently owned turn.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PlanUpdate {
    pub thread_id: String,
    pub turn_id: String,
    pub plan: Vec<PlanStep>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PlanStep {
    pub step: String,
    pub status: StepStatus,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StepStatus {
    Pending,
    InProgress,
    Completed,
}

impl PlanUpdate {
    pub fn for_turn(message: &Value, thread: &str, turn: &str) -> Option<Self> {
        if message.get("id").is_some()
            || message["method"] != "turn/plan/updated"
            || thread.is_empty()
            || turn.is_empty()
        {
            return None;
        }
        let update: Self = serde_json::from_value(message.get("params")?.clone()).ok()?;
        (update.thread_id == thread && update.turn_id == turn).then_some(update)
    }
}
