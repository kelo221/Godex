use super::*;
use serde_json::{Value, json};

const LOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const LOAD_POLL: std::time::Duration = std::time::Duration::from_millis(50);

pub(super) fn specs() -> Vec<Value> {
    let mut tools = vec![
        json!({
            "type": "function",
            "name": "ListSavedWorkflows",
            "description": "List saved workflows in this session's workspace. Loads definitions through the existing workspace workflow RPC when needed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": {"type":"string","enum":["project","global","all"]}
                },
                "additionalProperties": false
            }
        }),
        json!({
            "type": "function",
            "name": "GetSavedWorkflow",
            "description": "Read a saved workflow's description and argument schema in this session's workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": {"type":"string","enum":["project","global"]},
                    "name": {"type":"string","minLength":1,"maxLength":128}
                },
                "required": ["scope","name"],
                "additionalProperties": false
            }
        }),
    ];
    let mut list = tools[1].clone();
    list["name"] = json!("ListWorkflowRuns");
    list["description"] =
        json!("List up to 50 recent runs for a saved workflow in this workspace.");
    tools.push(list.clone());
    list["name"] = json!("GetWorkflowRun");
    list["description"] =
        json!("Read status, usage and artifact metadata for a run returned by ListWorkflowRuns.");
    list["inputSchema"]["properties"]["runId"] =
        json!({"type":"string","minLength":1,"maxLength":256});
    list["inputSchema"]["required"] = json!(["scope", "name", "runId"]);
    tools.push(list);
    tools
}

fn requested_scopes(args: &Value, tool: &str) -> Result<Vec<&'static str>, &'static str> {
    let Some(object) = args.as_object() else {
        return Err("Arguments must be an object.");
    };
    match tool {
        "ListSavedWorkflows" => {
            if object.keys().any(|key| key != "scope") {
                return Err("Unknown ListSavedWorkflows argument.");
            }
            match args
                .get("scope")
                .map_or(Some("all"), Value::as_str)
                .unwrap_or_default()
            {
                "project" => Ok(vec!["project"]),
                "global" => Ok(vec!["global"]),
                "all" => Ok(vec!["project", "global"]),
                _ => Err("Scope must be project, global, or all."),
            }
        }
        "GetSavedWorkflow" | "ListWorkflowRuns" | "GetWorkflowRun" => {
            if tool == "GetWorkflowRun"
                && args["runId"]
                    .as_str()
                    .is_none_or(|id| id.trim().is_empty() || id.len() > 256)
            {
                return Err("Missing or invalid workflow run ID.");
            }
            if object.keys().any(|key| {
                key != "scope" && key != "name" && !(key == "runId" && tool == "GetWorkflowRun")
            }) {
                return Err("Unknown GetSavedWorkflow argument.");
            }
            match args.get("scope").and_then(Value::as_str) {
                Some("project") => Ok(vec!["project"]),
                Some("global") => Ok(vec!["global"]),
                _ => Err("Scope must be project or global."),
            }
        }
        _ => Err("Workflow tool is unavailable."),
    }
}

fn run_result(
    history: &crate::shared::workflow_history::WorkflowHistory,
    id: Option<&str>,
) -> Result<String, String> {
    let mut rows = Vec::new();
    for run in &history.runs {
        let mut row = json!({"runId":run.run_id,"status":run.status,"createdAt":run.created_at,"updatedAt":run.updated_at,"spentTokens":run.spent_tokens});
        if let Some(id) = id {
            if id == run.run_id {
                row["stopReason"] = json!(run.stop_reason);
                row["artifacts"] = json!(
                    run.artifacts
                        .iter()
                        .flatten()
                        .map(|a| json!({"id":a.id,"kind":a.kind,"title":a.title}))
                        .collect::<Vec<_>>()
                );
                return Ok(row.to_string());
            }
        } else {
            rows.push(row);
        }
    }
    if id.is_some() {
        return Err("Run not found in recent history.".into());
    }
    Ok(json!({"runs":rows,"truncated":history.truncated.unwrap_or(false)}).to_string())
}

impl AppState {
    pub(super) fn workflow_tool(
        &mut self,
        sid: &str,
        call: godex_codex_bridge::DesktopCall,
        cx: &mut Context<Self>,
    ) {
        if self.phone_client.enabled || is_agy(sid) {
            let _ = call.reply.send((
                false,
                "Workflow tool is unavailable in this session.".into(),
            ));
            return;
        }
        let scopes = match requested_scopes(&call.args, &call.name) {
            Ok(scopes) => scopes,
            Err(error) => {
                let _ = call.reply.send((false, error.into()));
                return;
            }
        };
        if call.name != "ListSavedWorkflows"
            && call
                .args
                .get("name")
                .and_then(Value::as_str)
                .is_none_or(|name| name.trim().is_empty())
        {
            let _ = call
                .reply
                .send((false, "Workflow name is required.".into()));
            return;
        }
        let Some(entry) = self.native_threads.entries.get(sid) else {
            let _ = call
                .reply
                .send((false, "Native chat session is unavailable.".into()));
            return;
        };
        let ws_key = entry.ws.clone();
        let Some(workspace) = self.ws(&ws_key) else {
            let _ = call
                .reply
                .send((false, "Session workspace is unavailable.".into()));
            return;
        };
        if !call.workspace.is_absolute() || call.workspace != workspace.path {
            let _ = call.reply.send((
                false,
                "Workflow access is limited to this session's workspace.".into(),
            ));
            return;
        }

        self.ensure_spawned(&ws_key, cx);
        let name = call
            .args
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let tool = call.name.clone();
        let run_id = call.args["runId"].as_str().map(str::to_owned);
        let reply = call.reply;
        cx.spawn(async move |this, cx| {
            let deadline = std::time::Instant::now() + LOAD_TIMEOUT;
            let mut requested = false;
            let mut history_requested = false;
            loop {
                if reply.is_closed() {
                    break;
                }
                let loaded = this.update(cx, |state, cx| {
                    let Some(ws) = state.ws(&ws_key) else {
                        return Err("Workspace closed.".to_owned());
                    };
                    if !ws.started || ws.inbound.is_none() {
                        if !ws.pumping {
                            return Err("Workflow backend unavailable.".to_owned());
                        }
                        return Ok(None);
                    }
                    if !requested {
                        for scope in &scopes {
                            state.fetch_saved_workflows_for(&ws_key, scope, true, cx);
                        }
                        requested = true;
                    }
                    let Some(ws) = state.ws(&ws_key) else {
                        return Err("Session workspace is unavailable.".to_owned());
                    };
                    let mut lists = Vec::new();
                    for scope in &scopes {
                        let Some(query) = ws.saved_workflows.get(*scope) else {
                            return Ok(None);
                        };
                        if query.loading {
                            return Ok(None);
                        }
                        let Some(list) = query.value.as_ref() else {
                            return Err(query
                                .error
                                .clone()
                                .unwrap_or_else(|| "Workflow list request failed.".into()));
                        };
                        lists.push((*scope, list));
                    }
                    if matches!(tool.as_str(), "ListWorkflowRuns" | "GetWorkflowRun") {
                        let scope = scopes[0];
                        let name = name.as_deref().unwrap_or_default();
                        if !lists[0].1.workflows.iter().any(|w| w.name == name) {
                            return Err("Saved workflow not found.".into());
                        }
                        if !history_requested {
                            state.request_workflow_history(&ws_key, scope, name, true, cx);
                            history_requested = true;
                        }
                        let q = state
                            .ws(&ws_key)
                            .and_then(|ws| ws.workflow_histories.get(&format!("{scope}\0{name}")))
                            .ok_or_else(|| "Workflow history unavailable.".to_owned())?;
                        if q.loading {
                            return Ok(None);
                        }
                        let history = q.value.as_ref().ok_or_else(|| {
                            q.error
                                .clone()
                                .unwrap_or_else(|| "Workflow history unavailable.".into())
                        })?;
                        return run_result(history, run_id.as_deref()).map(Some);
                    }
                    let payload = if tool == "ListSavedWorkflows" {
                        let workflows = lists
                            .iter()
                            .flat_map(|(_, list)| list.workflows.iter())
                            .map(|workflow| {
                                json!({
                                    "scope":workflow.scope,
                                    "name":workflow.name,
                                    "description":workflow.description,
                                    "whenToUse":workflow.when_to_use,
                                    "arguments":workflow.args.iter().map(|(name,arg)| json!({
                                        "name":name,
                                        "type":arg.kind,
                                        "description":arg.description,
                                        "required":arg.required.unwrap_or(false),
                                        "default":arg.default
                                    })).collect::<Vec<_>>()
                                })
                            })
                            .collect::<Vec<_>>();
                        json!({"workflows":workflows})
                    } else {
                        let scope = scopes[0];
                        let result = lists
                            .iter()
                            .find(|(found, _)| *found == scope)
                            .and_then(|(_, list)| {
                                list.workflows.iter().find(|workflow| {
                                    Some(workflow.name.as_str()) == name.as_deref()
                                })
                            })
                            .map(|workflow| {
                                json!({
                                    "scope":workflow.scope,
                                    "name":workflow.name,
                                    "description":workflow.description,
                                    "whenToUse":workflow.when_to_use,
                                    "arguments":workflow.args.iter().map(|(name,arg)| json!({
                                        "name":name,
                                        "type":arg.kind,
                                        "description":arg.description,
                                        "required":arg.required.unwrap_or(false),
                                        "default":arg.default
                                    })).collect::<Vec<_>>()
                                })
                            });
                        let Some(result) = result else {
                            return Err(
                                "Saved workflow not found in this workspace and scope.".into()
                            );
                        };
                        result
                    };
                    Ok(Some(payload.to_string()))
                });
                match loaded {
                    Ok(Ok(Some(payload))) => {
                        let _ = reply.send((true, payload));
                        break;
                    }
                    Ok(Err(error)) => {
                        let _ = reply.send((false, error));
                        break;
                    }
                    Err(_) => break,
                    Ok(Ok(None)) if std::time::Instant::now() >= deadline => {
                        let _ = reply.send((
                            false,
                            "Workflow list request is still pending. Retry shortly.".into(),
                        ));
                        break;
                    }
                    Ok(Ok(None)) => cx.background_executor().timer(LOAD_POLL).await,
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{requested_scopes, specs};
    use serde_json::json;

    #[test]
    fn workflow_tools_expose_list_and_scoped_detail_contracts() {
        let tools = specs();
        let names = tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "ListSavedWorkflows",
                "GetSavedWorkflow",
                "ListWorkflowRuns",
                "GetWorkflowRun"
            ]
        );
        assert!(
            requested_scopes(&json!({"scope":"project","name":"amber"}), "GetWorkflowRun").is_err()
        );
        assert_eq!(tools[0]["inputSchema"]["additionalProperties"], false);
        assert_eq!(
            tools[1]["inputSchema"]["required"],
            json!(["scope", "name"])
        );
    }

    #[test]
    fn workflow_scope_validation_is_strict_and_defaults_list_to_all() {
        assert_eq!(
            requested_scopes(&json!({}), "ListSavedWorkflows"),
            Ok(vec!["project", "global"])
        );
        assert_eq!(
            requested_scopes(&json!({"scope":"project"}), "ListSavedWorkflows"),
            Ok(vec!["project"])
        );
        assert!(requested_scopes(&json!({"scope":"workspace"}), "ListSavedWorkflows").is_err());
        assert!(
            requested_scopes(
                &json!({"scope":"project","extra":true}),
                "ListSavedWorkflows"
            )
            .is_err()
        );
        assert_eq!(
            requested_scopes(
                &json!({"scope":"global","name":"build"}),
                "GetSavedWorkflow"
            ),
            Ok(vec!["global"])
        );
    }
}

#[test]
fn run_detail_omits_inputs_and_never_substitutes_a_different_run() {
    let history=crate::shared::workflow_history::WorkflowHistory::parse(&json!({"runs":[{"runId":"abc","name":"amber","status":"completed","createdAt":1,"updatedAt":2,"spentTokens":10,"args":{"value":"private-input"},"artifacts":[{"id":"a","kind":"file","title":"Result","version":1}]}]}),"amber").unwrap();
    let result = run_result(&history, Some("abc")).unwrap();
    assert!(result.contains("Result") && !result.contains("private-input"));
    assert!(run_result(&history, Some("missing")).is_err());
    assert!(
        !run_result(&history, None)
            .unwrap()
            .contains("private-input")
    );
}
