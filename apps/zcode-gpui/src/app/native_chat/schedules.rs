use super::*;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_DELAY_SECONDS: u64 = 365 * 24 * 60 * 60;

#[derive(Clone, Debug)]
pub(super) struct Reminder {
    id: String,
    title: String,
    message: String,
    due_at_ms: u64,
    workspace: std::path::PathBuf,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn schema(properties: serde_json::Value, required: &[&str]) -> serde_json::Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

fn tool(name: &str, description: &str, input_schema: serde_json::Value) -> serde_json::Value {
    json!({"type":"function", "name":name, "description":description, "inputSchema":input_schema})
}

pub(super) fn specs() -> Vec<serde_json::Value> {
    vec![
        tool(
            "ReminderCreate",
            "Create a one-shot desktop reminder in this conversation. It appears in the transcript when due; it does not run an agent or execute work. Reminders exist only until this GPUI process exits. delaySeconds is from now (1 to 31536000).",
            schema(
                json!({
                    "title":{"type":"string","minLength":1,"maxLength":120},
                    "message":{"type":"string","minLength":1,"maxLength":2000},
                    "delaySeconds":{"type":"integer","minimum":1,"maximum":31536000}
                }),
                &["title", "message", "delaySeconds"],
            ),
        ),
        tool(
            "ReminderList",
            "List one-shot reminders for this conversation and workspace. Read-only. Reminders are in-memory and disappear when the GPUI process exits.",
            schema(json!({}), &[]),
        ),
        tool(
            "ReminderUpdate",
            "Update a reminder in this conversation. Supply a returned reminder id and at least one of title, message, or delaySeconds; delaySeconds is from now. This only changes a transcript reminder and never schedules agent execution.",
            schema(
                json!({
                    "id":{"type":"string","minLength":1,"maxLength":100},
                    "title":{"type":"string","minLength":1,"maxLength":120},
                    "message":{"type":"string","minLength":1,"maxLength":2000},
                    "delaySeconds":{"type":"integer","minimum":1,"maximum":31536000}
                }),
                &["id"],
            ),
        ),
        tool(
            "ReminderDelete",
            "Delete a reminder by its returned id from this conversation. It will no longer produce a transcript notice.",
            schema(
                json!({"id":{"type":"string","minLength":1,"maxLength":100}}),
                &["id"],
            ),
        ),
    ]
}

fn success(call: godex_codex_bridge::DesktopCall, value: serde_json::Value) {
    let _ = call.reply.send((true, value.to_string()));
}

fn failure(call: godex_codex_bridge::DesktopCall, reason: &str) {
    let _ = call.reply.send((false, reason.to_owned()));
}

fn reminder_json(reminder: &Reminder) -> serde_json::Value {
    json!({
        "id": reminder.id,
        "title": reminder.title,
        "message": reminder.message,
        "dueAtMs": reminder.due_at_ms,
        "workspace": reminder.workspace,
    })
}

impl AppState {
    pub(super) fn schedule_tool(
        &mut self,
        sid: &str,
        call: godex_codex_bridge::DesktopCall,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.native_threads.entries.get(sid) else {
            failure(call, "Reminder session is unavailable.");
            return;
        };
        let Some(workspace) = self.ws(&entry.ws).map(|w| w.path.clone()) else {
            return;
        };
        if !workspace.is_absolute() || call.workspace != workspace {
            failure(call, "Reminder workspace does not match this conversation.");
            return;
        }
        let reminders = &mut self.native_threads.reminders;
        let list = reminders.entry(sid.to_owned()).or_default();
        match call.name.as_str() {
            "ReminderCreate" => {
                let Some(title) = call.args["title"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty() && s.len() <= 120)
                else {
                    failure(call, "Reminder title is required.");
                    return;
                };
                let Some(message) = call.args["message"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty() && s.len() <= 2000)
                else {
                    failure(call, "Reminder message is required.");
                    return;
                };
                let Some(delay) = call.args["delaySeconds"]
                    .as_u64()
                    .filter(|n| (1..=MAX_DELAY_SECONDS).contains(n))
                else {
                    failure(call, "delaySeconds must be an integer from 1 to 31536000.");
                    return;
                };
                if call.args.as_object().is_none_or(|o| o.len() != 3) {
                    failure(call, "Invalid ReminderCreate arguments.");
                    return;
                }
                if list.len() >= 100 {
                    failure(call, "This chat already has 100 pending reminders.");
                    return;
                }
                let id = uuid::Uuid::now_v7().to_string();
                let reminder = Reminder {
                    id: id.clone(),
                    title: title.to_owned(),
                    message: message.to_owned(),
                    due_at_ms: now_ms().saturating_add(delay.saturating_mul(1000)),
                    workspace: workspace.clone(),
                };
                list.push(reminder.clone());
                Self::start_timer(sid.to_owned(), reminder.clone(), cx);
                success(call, json!({"reminder":reminder_json(&reminder)}));
            }
            "ReminderList" => {
                if call.args.as_object().is_none_or(|o| !o.is_empty()) {
                    failure(call, "ReminderList takes no arguments.");
                    return;
                }
                success(
                    call,
                    json!({"reminders":list.iter().map(reminder_json).collect::<Vec<_>>()}),
                );
            }
            "ReminderUpdate" => {
                let Some(id) = call.args["id"].as_str().filter(|s| !s.is_empty()) else {
                    failure(call, "Reminder id is required.");
                    return;
                };
                let Some(index) = list.iter().position(|item| item.id == id) else {
                    failure(call, "Reminder id was not found in this conversation.");
                    return;
                };
                let Some(args) = call.args.as_object() else {
                    failure(call, "Invalid ReminderUpdate arguments.");
                    return;
                };
                if args
                    .keys()
                    .any(|key| !["id", "title", "message", "delaySeconds"].contains(&key.as_str()))
                    || args.len() < 2
                {
                    failure(call, "Supply id and at least one valid update field.");
                    return;
                }
                let mut updated = list[index].clone();
                if let Some(value) = args.get("title") {
                    let Some(value) = value
                        .as_str()
                        .filter(|s| !s.trim().is_empty() && s.len() <= 120)
                    else {
                        failure(call, "Invalid reminder title.");
                        return;
                    };
                    updated.title = value.to_owned();
                }
                if let Some(value) = args.get("message") {
                    let Some(value) = value
                        .as_str()
                        .filter(|s| !s.trim().is_empty() && s.len() <= 2000)
                    else {
                        failure(call, "Invalid reminder message.");
                        return;
                    };
                    updated.message = value.to_owned();
                }
                if let Some(value) = args.get("delaySeconds") {
                    let Some(delay) = value
                        .as_u64()
                        .filter(|n| (1..=MAX_DELAY_SECONDS).contains(n))
                    else {
                        failure(call, "delaySeconds must be an integer from 1 to 31536000.");
                        return;
                    };
                    updated.due_at_ms = now_ms().saturating_add(delay.saturating_mul(1000));
                }
                list[index] = updated.clone();
                // 定时器从所有者读取最新文案，只有到期时间变化才需要重新调度。
                if args.contains_key("delaySeconds") {
                    Self::start_timer(sid.to_owned(), updated.clone(), cx);
                }
                success(call, json!({"reminder":reminder_json(&updated)}));
            }
            "ReminderDelete" => {
                let Some(id) = call.args["id"].as_str().filter(|s| !s.is_empty()) else {
                    failure(call, "Reminder id is required.");
                    return;
                };
                if call.args.as_object().is_none_or(|o| o.len() != 1) {
                    failure(call, "Invalid ReminderDelete arguments.");
                    return;
                }
                let Some(index) = list.iter().position(|item| item.id == id) else {
                    failure(call, "Reminder id was not found in this conversation.");
                    return;
                };
                let removed = list.remove(index);
                success(call, json!({"deleted":true,"id":removed.id}));
            }
            _ => failure(call, "Unsupported reminder tool."),
        }
    }

    fn start_timer(sid: String, reminder: Reminder, cx: &mut Context<Self>) {
        let wait = Duration::from_millis(reminder.due_at_ms.saturating_sub(now_ms()));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |state, cx| {
                let Some(entry) = state.native_threads.entries.get(&sid) else {
                    return;
                };
                if state
                    .ws(&entry.ws)
                    .is_none_or(|w| w.path != reminder.workspace)
                {
                    return;
                }
                let Some(items) = state.native_threads.reminders.get_mut(&sid) else {
                    return;
                };
                let Some(index) = items.iter().position(|item| {
                    item.id == reminder.id && item.due_at_ms == reminder.due_at_ms
                }) else {
                    return;
                };
                let reminder = items.remove(index);
                let Some(conversation) = state.conversations.get_mut(&sid) else {
                    return;
                };
                append(
                    conversation,
                    TurnText::Assistant(format!(
                        "Reminder: {} — {}",
                        reminder.title, reminder.message
                    )),
                );
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_only_native_reminder_crud_and_documents_lifecycle() {
        let specs = specs();
        let names = specs
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "ReminderCreate",
                "ReminderList",
                "ReminderUpdate",
                "ReminderDelete"
            ]
        );
        assert!(
            specs[0]["description"]
                .as_str()
                .unwrap()
                .contains("does not run an agent")
        );
        assert!(
            specs[0]["description"]
                .as_str()
                .unwrap()
                .contains("process exits")
        );
        assert_eq!(
            specs[0]["inputSchema"]["required"],
            json!(["title", "message", "delaySeconds"])
        );
        assert_eq!(specs[1]["inputSchema"]["additionalProperties"], false);
    }
}
