use super::*;
use godex_codex_bridge::{DesktopCall, PlanStep, StepStatus};
use serde_json::Value;
use std::sync::LazyLock;

pub(super) fn diagnostics_enabled(cx: &gpui::App) -> bool {
    cx.try_global::<crate::shared::preferences::PreferenceOwner>()
        .is_none_or(|o| o.0.read(cx).snapshot.lsp_diagnostics())
}

pub(super) fn catalog() -> &'static [Value] {
    static TOOLS: LazyLock<Vec<Value>> = LazyLock::new(|| {
        let mut out = vec![];
        for (name, description) in [
            (
                "ListSubagents",
                "List enabled read-only named profiles with their exact providers, models and efforts. Use SpawnSubagent for an explicitly requested profile.",
            ),
            (
                "ListModels",
                "List the desktop's current ChatGPT model IDs and reasoning efforts, and available Antigravity models. Includes enabled read-only profiles for SpawnSubagent.",
            ),
            (
                "AntigravityUsage",
                "Refresh model quota percentages remaining and reset times using the installed agy CLI.",
            ),
            (
                "TodoRead",
                "Read this chat's right-panel Tasks including completed and manually edited items.",
            ),
        ] {
            out.push(json!({"type":"function","name":name,"description":description,"inputSchema":{"type":"object","properties":{},"additionalProperties":false}}));
        }
        out.push(json!({"type":"function","name":"TodoWrite","description":"Merge task updates into this chat's Tasks by description. Omitted items and manual decisions are preserved. Reuse the same content to report completion. Completed items await TodoVerify.","inputSchema":{"type":"object","properties":{"todos":{"type":"array","minItems":1,"maxItems":100,"items":{"type":"object","properties":{"content":{"type":"string","minLength":1,"maxLength":500},"status":{"type":"string","enum":["pending","in_progress","completed"]}},"required":["content","status"],"additionalProperties":false}}},"required":["todos"],"additionalProperties":false}}));
        out.push(json!({"type":"function","name":"Diagnostics","description":"Check existing workspace files. JSON and JS/TS syntax checks available. Full access also enables installed project language servers for Rust, C# and JS/TS, which may execute project build scripts.","inputSchema":{"type":"object","properties":{"paths":{"type":"array","minItems":1,"maxItems":20,"items":{"type":"string","minLength":1,"maxLength":4096}}},"required":["paths"],"additionalProperties":false}}));
        out.push(review::spec());
        out.extend(sessions::specs());
        out.extend(schedules::specs());
        out.extend(workflows::specs());
        out
    });
    &TOOLS
}

pub(super) fn steps(args: &Value) -> Result<Vec<PlanStep>, &'static str> {
    let error = "Expected 1-100 todos with content and status.";
    let list = args["todos"]
        .as_array()
        .filter(|v| (1..=100).contains(&v.len()) && args.as_object().is_some_and(|o| o.len() == 1))
        .ok_or(error)?;
    list.iter()
        .map(|item| {
            let step = item["content"]
                .as_str()
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty()
                        && s.chars().count() <= 500
                        && item.as_object().is_some_and(|o| o.len() == 2)
                })
                .ok_or(error)?;
            let status = match item["status"].as_str() {
                Some("pending") => StepStatus::Pending,
                Some("in_progress") => StepStatus::InProgress,
                Some("completed") => StepStatus::Completed,
                _ => return Err(error),
            };
            Ok(PlanStep {
                step: step.to_owned(),
                status,
            })
        })
        .collect()
}

impl AppState {
    pub(super) fn capability_call(&mut self, sid: &str, call: DesktopCall, cx: &mut Context<Self>) {
        let Some(entry) = self.native_threads.entries.get(sid) else {
            return;
        };
        let ws = entry.ws.clone();
        if self.ws(&ws).is_none_or(|w| w.path != call.workspace) {
            let _ = call.reply.send((false, "Workspace unavailable.".into()));
            return;
        }
        let planning = entry.planning_at_start;
        let empty = call.args == json!({});
        let result = match call.name.as_str() {
            "ListSubagents" if empty => Ok(call.subagents),
            "ListModels" if empty => {
                // 设置页未打开时选择器为空。单独读取目录，不改变聊天模型或委派开关。
                let catalog = self.native.agy.list_catalog();
                let chat=self.native.models().iter().map(|m|json!({"id":m.id,"name":m.name,"efforts":m.efforts,"defaultEffort":m.default_effort})).collect();
                let _ = worker(async move {
                    if !call.reply.is_closed() {
                        let models = catalog
                            .get_or_try_init(godex_codex_bridge::agy::models)
                            .await
                            .cloned()
                            .unwrap_or_default();
                        let _ = call.reply.send(model_result(chat, models, call.subagents));
                    }
                });
                return;
            }
            "AntigravityUsage" if empty => {
                let _ = worker(async move {
                    let result=match godex_codex_bridge::agy::discover().await {
                        Ok(data)=>(true,json!({"quota":data.quota.into_iter().map(|(name,left,reset)|json!({"name":name,"percentRemaining":left,"reset":reset})).collect::<Vec<_>>(),"models":data.models}).to_string()),
                        Err(_)=>(false,"Unable to refresh Antigravity. Check agy installation and login.".into())
                    };
                    let _ = call.reply.send(result);
                });
                return;
            }
            "TodoVerify" if planning => Err("Plan mode cannot verify implementation."),
            "TodoVerify" => self.submit_review(&ws, sid, &call.args, cx),
            "TodoRead" if empty => self.desktop_todos(&ws, sid, vec![], cx).map(|data| {
                self.native_threads
                    .entries
                    .get_mut(sid)
                    .unwrap()
                    .review
                    .describe(data)
            }),
            "TodoWrite" => steps(&call.args)
                .and_then(|v| self.desktop_todos(&ws, sid, v, cx))
                .map(|data| {
                    let review = &mut self.native_threads.entries.get_mut(sid).unwrap().review;
                    if !planning {
                        review.plan();
                    }
                    review.describe(data)
                }),
            n if n.starts_with("Reminder") => return self.schedule_tool(sid, call, cx),
            n if n.contains("Workflow") => return self.workflow_tool(sid, call, cx),
            n if n.contains("Session") => {
                return self.session_tool(sid, call, cx);
            }
            _ => Err("Invalid desktop tool arguments."),
        };
        let _ = call.reply.send(match result {
            Ok(v) => (true, v.to_string()),
            Err(e) => (false, e.into()),
        });
    }
}

pub(super) fn model_result(
    chat: Vec<Value>,
    models: Vec<(String, String)>,
    subagents: Value,
) -> (bool, String) {
    let mut unavailable = vec![];
    if chat.is_empty() {
        unavailable.push("chatgpt");
    }
    if models.is_empty() {
        unavailable.push("agy");
    }
    let agy = models
        .into_iter()
        .map(|(id, name)| json!({"id":id,"name":name}))
        .collect::<Vec<_>>();
    (
        unavailable.len() != 2,
        json!({"chatgpt":chat,"agy":agy,"unavailable":unavailable,"namedSubagentInvocation":subagents.as_array().is_some_and(|a|!a.is_empty()),"subagents":subagents})
            .to_string(),
    )
}
