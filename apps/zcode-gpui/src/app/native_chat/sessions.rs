use super::*;
use serde_json::{Value, json};

pub(super) fn specs() -> Vec<Value> {
    vec![
        json!({
            "type":"function",
            "name":"ListSessions",
            "description":"List Codex sessions available in this workspace. Read-only.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }),
        json!({
            "type":"function",
            "name":"ReadSession",
            "description":"Read up to 100 recent visible transcript messages from a Codex session in this workspace. Use an ID returned by ListSessions. Read-only.",
            "inputSchema":{"type":"object","properties":{"id":{"type":"string","minLength":1,"maxLength":128}},"required":["id"],"additionalProperties":false}
        }),
        json!({
            "type":"function",
            "name":"RenameSession",
            "description":"Rename the current Codex session in this workspace. This changes its persisted title.",
            "inputSchema":{"type":"object","properties":{"title":{"type":"string","minLength":1,"maxLength":120}},"required":["title"],"additionalProperties":false}
        }),
    ]
}

fn operation(name: &str, args: &Value) -> Option<Operation> {
    match name {
        "ListSessions" if args.as_object().is_some_and(|o| o.is_empty()) => Some(Operation::List),
        "ReadSession"
            if args.as_object().is_some_and(|o| o.len() == 1)
                && args["id"].as_str().is_some_and(valid_thread_id) =>
        {
            Some(Operation::Read(args["id"].as_str()?.to_owned()))
        }
        "RenameSession"
            if args.as_object().is_some_and(|o| o.len() == 1)
                && args["title"].as_str().is_some_and(valid_title) =>
        {
            Some(Operation::Rename(args["title"].as_str()?.trim().to_owned()))
        }
        _ => None,
    }
}

fn valid_thread_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 128 && !id.contains('/') && !id.contains('\\')
}

fn valid_title(title: &str) -> bool {
    !title.trim().is_empty() && title.chars().count() <= 120
}

fn workspace_matches(entry_workspace: &str, call_workspace: &std::path::Path) -> bool {
    entry_workspace
        == crate::backend::workspace::strip_verbatim_prefix(&call_workspace.to_string_lossy())
}

impl AppState {
    pub(super) fn session_tool(
        &mut self,
        sid: &str,
        call: godex_codex_bridge::DesktopCall,
        cx: &mut Context<Self>,
    ) {
        if self.phone_client.enabled || is_agy(sid) {
            let _ = call
                .reply
                .send((false, "Session tools unavailable.".into()));
            return;
        }
        let Some(entry) = self.native_threads.entries.get(sid) else {
            let _ = call
                .reply
                .send((false, "Native session unavailable.".into()));
            return;
        };
        let workspace = call.workspace.clone();
        if !workspace_matches(&entry.ws, &workspace) {
            let _ = call.reply.send((false, "Workspace scope mismatch.".into()));
            return;
        }
        let Some(operation) = operation(&call.name, &call.args) else {
            let _ = call
                .reply
                .send((false, "Invalid session tool request.".into()));
            return;
        };
        if let Operation::Rename(title) = &operation {
            let title = title.clone();
            let Some(thread) = entry.remote.clone() else {
                let _ = call
                    .reply
                    .send((false, "Current Codex session is not persisted yet.".into()));
                return;
            };
            let sid = sid.to_owned();
            let workspace_key = entry.ws.clone();
            let workspace = workspace.clone();
            let worker_thread = thread.clone();
            let reply = call.reply;
            let (tx, rx) = oneshot::channel();
            if worker(async move {
                let result = async {
                    let mut server = server().await?;
                    let renamed = server
                        .rename_thread(&worker_thread, &workspace, &title)
                        .await;
                    let _ = server.shutdown().await;
                    renamed
                }
                .await;
                let _ = tx.send(result.map(|()| title));
            })
            .is_err()
            {
                let _ = reply.send((false, "Could not start session rename.".into()));
                return;
            }
            cx.spawn(async move |this, cx| match rx.await {
                Ok(Ok(title)) => {
                    let updated_title = title.clone();
                    let _ = this.update(cx, |state, cx| {
                        if let Some(entry) = state.native_threads.entries.get_mut(&sid)
                            && entry.ws == workspace_key
                            && entry.remote.as_deref() == Some(thread.as_str())
                        {
                            entry.title = format_preview(&updated_title, 60);
                            cx.notify();
                        }
                    });
                    let _ = reply.send((true, json!({"renamed":true,"title":title}).to_string()));
                }
                Ok(Err(error)) => {
                    let _ = reply.send((false, format!("Session rename failed: {error}")));
                }
                Err(_) => {
                    let _ = reply.send((false, "Session rename worker unavailable.".into()));
                }
            })
            .detach();
            return;
        }
        let reply = call.reply;
        let _ = worker(async move {
            let result = async {
                let mut server = server().await?;
                let output = match operation {
                    Operation::List => {
                        let rows = server.threads().await?.into_iter()
                            .filter(|t| t.cwd == workspace && t.parent_thread_id.is_none())
                            .map(|t| json!({"id":t.id,"title":t.name.filter(|n| !n.trim().is_empty()).unwrap_or(t.preview),"updatedAt":t.updated_at}))
                            .collect::<Vec<_>>();
                        json!({"sessions":rows})
                    }
                    Operation::Read(id) => {
                        let rows = server.thread_text(&id, &workspace).await?;
                        let total = rows.len();
                        let mut transcript = rows.into_iter().rev().take(100).map(|(row,_)| match row {
                            TurnText::User(text) => json!({"role":"user","text":text}),
                            TurnText::Assistant(text) | TurnText::Proposal { text,.. } => json!({"role":"assistant","text":text}),
                            TurnText::Agent{role,status,task,..}=>json!({"role":"tool","name":role,"status":status,"task":task}),
                            TurnText::Tool { key, name, status,.. } => json!({"role":"tool","id":key,"name":name,"status":status}),
                        }).collect::<Vec<_>>();
                        let mut remaining=48000usize;
                        transcript.truncate(transcript.iter().take_while(|row|{
                            let bytes=row.to_string().len();
                            if bytes>remaining {return false;}
                            remaining-=bytes;
                            true
                        }).count());
                        transcript.reverse();
                        let truncated = total > transcript.len();
                        json!({"id":id,"messages":transcript,"truncated":truncated})
                    }
                    Operation::Rename(_) => unreachable!("rename is handled above"),
                };
                let _ = server.shutdown().await;
                Ok::<_, io::Error>(output)
            }.await;
            let (ok, text) = match result {
                Ok(value) => (true, value.to_string()),
                Err(error) => (false, format!("Session request failed: {error}")),
            };
            let _ = reply.send((ok, text));
        });
    }
}

enum Operation {
    List,
    Read(String),
    Rename(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_only_supported_session_operations() {
        let tools = specs();
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0]["name"], "ListSessions");
        assert_eq!(tools[1]["name"], "ReadSession");
        assert_eq!(tools[2]["name"], "RenameSession");
        assert!(
            matches!(operation("RenameSession", &json!({"title":"x"})), Some(Operation::Rename(title)) if title == "x")
        );
        assert!(operation("RenameSession", &json!({"title":" "})).is_none());
        assert!(operation("SetSessionPinned", &json!({"id":"t","pinned":true})).is_none());
        assert!(operation("SetSessionArchived", &json!({"id":"t","archived":true})).is_none());
    }

    #[test]
    fn validates_ids_and_exact_workspace_scope() {
        assert!(matches!(
            operation("ListSessions", &json!({})),
            Some(Operation::List)
        ));
        assert!(
            matches!(operation("ReadSession", &json!({"id":"thread-1"})), Some(Operation::Read(id)) if id == "thread-1")
        );
        assert!(operation("ReadSession", &json!({"id":"../other"})).is_none());
        assert!(operation("ReadSession", &json!({"id":"thread-1","extra":true})).is_none());
        assert!(workspace_matches(
            r"C:\work",
            std::path::Path::new(r"C:\work")
        ));
        assert!(!workspace_matches(
            r"C:\work",
            std::path::Path::new(r"C:\other")
        ));
    }
}
