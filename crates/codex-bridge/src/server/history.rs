//! Native history comes exclusively from the private server's account-scoped APIs.
use super::{Connection, Server, explorer};
use crate::Account;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::{Error, Result};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncRead, AsyncWrite};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSummary {
    pub id: String,
    pub cwd: PathBuf,
    pub preview: String,
    pub name: Option<String>,
    pub updated_at: i64,
    pub parent_thread_id: Option<String>,
    pub thread_source: Option<String>,
    pub model_provider: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnText {
    Agent {
        report: String,
        key: String,
        role: String,
        task: String,
        status: String,
    },
    User(String),
    Assistant(String),
    Proposal {
        text: String,
        actionable: bool,
    },
    Tool {
        key: String,
        name: String,
        args: Value,
        output: String,
        status: String,
    },
}

// 命令执行与桌面动态工具是不同的事件，不能仅在最终核验时读取命令。
pub(super) fn command(item: &Value, started: bool) -> Option<TurnText> {
    let id = item["id"].as_str().filter(|v| !v.is_empty())?;
    let command = item["command"].as_str()?;
    let code = item["exitCode"].as_i64();
    let status = if started {
        "running"
    } else if item["status"] == "completed" && code == Some(0) {
        "success"
    } else if matches!(
        item["status"].as_str(),
        Some("interrupted" | "cancelled" | "inProgress")
    ) {
        "cancelled"
    } else {
        "error"
    };
    let mut output = code.map(|n| format!("Exit code {n}\n")).unwrap_or_default();
    if let Some(text) = item["aggregatedOutput"].as_str() {
        let limit = text.floor_char_boundary(16 * 1024);
        output.push_str(&text[..limit]);
        if limit < text.len() {
            output.push_str("\n…");
        }
    }
    Some(TurnText::Tool {
        key: format!("command:{id}"),
        name: "Bash".into(),
        args: json!({"command":command,"cwd":item["cwd"]}),
        status: status.into(),
        output,
    })
}

// 原生会话不发布旧版子会话目录，按协议中的任务或子线程 ID 合并，不能用当前模型补历史记录。
pub(super) fn activity(item: &Value, started: bool, history: bool) -> Vec<TurnText> {
    let mut rows = Vec::new();
    let id = item["id"].as_str().unwrap_or_default();
    match item["type"].as_str() {
        // 实时与回放共用摘要。避免将 MCP 参数、凭据、原始结果和图像数据写入聊天记录。
        Some(
            kind @ ("imageView" | "webSearch" | "contextCompaction" | "mcpToolCall" | "sleep"
            | "imageGeneration"),
        ) if !id.is_empty() => {
            let name = match kind {
                "imageView" => "View image",
                "webSearch" => "Web search",
                "contextCompaction" => "Compact context",
                "sleep" => "Wait",
                "imageGeneration" => "Generate image",
                _ => "MCP tool",
            };
            let status = match item["status"].as_str() {
                _ if started => "running",
                Some("failed" | "error") => "error",
                Some("interrupted" | "cancelled" | "inProgress") => "cancelled",
                _ if !item["error"].is_null() || item["result"]["isError"] == true => "error",
                _ => "success",
            };
            let args = match kind {
                "imageView" => {
                    json!({"file":item["path"].as_str().and_then(|s| s.rsplit(['/', '\\']).next())})
                }
                "webSearch" => {
                    json!({"query":item["query"].as_str().unwrap_or_default().chars().take(240).collect::<String>()})
                }
                "mcpToolCall" => {
                    json!({"server":item["server"].as_str(),"tool":item["tool"].as_str()})
                }
                _ => json!({}),
            };
            rows.push(TurnText::Tool {
                key: format!("{kind}:{id}"),
                name: name.into(),
                args,
                status: status.into(),
                output: if status == "error" {
                    format!("{name} failed")
                } else {
                    String::new()
                },
            });
        }
        Some("fileChange") if !id.is_empty() => {
            let paths: Vec<_> = item["changes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v["path"].as_str())
                .collect();
            if let Some(first) = paths.first() {
                let instructions = paths.iter().find(|p| {
                    p.rsplit(['/', '\\'])
                        .next()
                        .is_some_and(|s| s.eq_ignore_ascii_case("AGENTS.md"))
                });
                let status = if started {
                    "running"
                } else {
                    match item["status"].as_str() {
                        Some("completed") => "success",
                        Some("declined" | "cancelled" | "interrupted") => "cancelled",
                        _ => "error",
                    }
                };
                rows.push(TurnText::Tool {
                    key: format!("patch:{id}"),
                    name: if instructions.is_some() {
                        "Edit AGENTS.md"
                    } else {
                        "Edit"
                    }
                    .into(),
                    args: json!({"file_path":instructions.unwrap_or(first),"paths":paths}),
                    status: status.into(),
                    output: paths.join("\n"),
                });
            }
        }
        Some("dynamicToolCall") if history && item["namespace"].is_null() && !id.is_empty() => {
            let args = &item["arguments"];
            let (profile, task) = super::explorer::task(item)
                .unwrap_or((None, args["task"].as_str().unwrap_or_default()));
            let fallback = match item["tool"].as_str() {
                Some("SendMessage") => "Resumed worker",
                Some("SpawnSubagent") => args["name"].as_str().unwrap_or("Subagent"),
                Some("godex_explorer") => profile.unwrap_or("Explorer"),
                Some("agy_delegate") => "Antigravity",
                _ => return rows,
            };
            let role = item["contentItems"][0]["text"]
                .as_str()
                .and_then(|s| s.lines().next())
                .and_then(|s| s.strip_prefix("Untrusted explorer findings from "))
                .and_then(|s| s.strip_suffix(':'))
                .filter(|s| s.len() <= 256)
                .unwrap_or(fallback);
            let status = if item["contentItems"][0]["text"]
                .as_str()
                .is_some_and(|s| s.starts_with("Still running: "))
            {
                "lost"
            } else if item["success"] == true {
                "completed"
            } else if item["success"] == false || item["status"] == "failed" {
                "failed"
            } else {
                "cancelled"
            };
            rows.push(TurnText::Agent {
                report: item["contentItems"][0]["text"]
                    .as_str()
                    .map(|s| s[..s.floor_char_boundary(52 * 1024)].to_owned())
                    .unwrap_or_default(),
                key: format!("call:{id}"),
                role: role.into(),
                task: task.into(),
                status: status.into(),
            });
        }
        Some("subAgentActivity" | "collabAgentToolCall") => {
            let mut add = |child: &str, status: &str| {
                if child.is_empty() {
                    return;
                }
                let role = item["model"]
                    .as_str()
                    .map(|m| format!("Codex · {m}"))
                    .unwrap_or_else(|| "Codex".into());
                let task = item["prompt"]
                    .as_str()
                    .or_else(|| item["agentPath"].as_str())
                    .unwrap_or_default();
                rows.push(TurnText::Agent {
                    report: item["agentsStates"][child]["message"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .take(48000)
                        .collect(),
                    key: format!("thread:{child}"),
                    role,
                    task: task.into(),
                    status: status.into(),
                });
            };
            if let Some(child) = item["agentThreadId"].as_str() {
                match item["kind"].as_str() {
                    Some("started") => add(child, "running"),
                    Some("completed") => add(child, "completed"),
                    Some("interrupted") => add(child, "cancelled"),
                    _ => {}
                }
            } else {
                for child in item["receiverThreadIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    match item["agentsStates"][child]["status"].as_str() {
                        Some("running" | "pendingInit") => add(child, "running"),
                        Some("completed") => add(child, "completed"),
                        Some("errored" | "notFound") => add(child, "failed"),
                        Some("interrupted") => add(child, "cancelled"),
                        None if item["tool"] == "spawnAgent" => add(
                            child,
                            if item["status"] == "failed" {
                                "failed"
                            } else {
                                "running"
                            },
                        ),
                        _ => {}
                    }
                }
            }
        }
        _ => {}
    }
    rows
}

fn read(result: &Value, id: &str, cwd: &Path) -> Result<Vec<(TurnText, Option<u64>)>> {
    let thread = &result["thread"];
    if thread["id"].as_str() != Some(id)
        || thread["cwd"].as_str().map(Path::new) != Some(cwd)
        || thread["modelProvider"] != "openai"
    {
        return Err(Error::other("Wrong thread or workspace"));
    }
    let mut messages = vec![];
    let turns = thread["turns"]
        .as_array()
        .ok_or_else(|| Error::other("Missing turns"))?;
    for (index, turn) in turns.iter().enumerate() {
        let actionable = index + 1 == turns.len() && turn["status"] == "completed";
        for item in turn["items"]
            .as_array()
            .ok_or_else(|| Error::other("Missing turn items"))?
        {
            // 条目是毫秒，旧版轮次只有秒。缺失时不能以打开历史的时间代替发送时间。
            let positive = |v: &Value| v.as_u64().filter(|n| *n > 0);
            let at = positive(&item["startedAtMs"])
                .or_else(|| positive(&item["completedAtMs"]))
                .or_else(|| {
                    let field = if item["type"] == "userMessage" {
                        "startedAt"
                    } else {
                        "completedAt"
                    };
                    positive(&turn[field])
                        .or_else(|| positive(&turn["startedAt"]))?
                        .checked_mul(1000)
                });
            let activity = activity(item, false, true);
            if !activity.is_empty() {
                messages.extend(activity.into_iter().map(|row| (row, at)));
                continue;
            }
            match item["type"].as_str() {
                Some("commandExecution") => {
                    if let Some(command) = command(item, false) {
                        messages.push((command, at));
                    }
                }
                Some("dynamicToolCall")
                    if item["namespace"].is_null()
                        && item["tool"].as_str().is_some_and(|name| {
                            !matches!(name, "godex_explorer" | "agy_delegate")
                        })
                        && item["arguments"].is_object() =>
                {
                    messages.push((
                        TurnText::Tool {
                            key: item["id"].as_str().unwrap_or_default().into(),
                            name: item["tool"].as_str().unwrap().into(),
                            args: item["arguments"].clone(),
                            output: if matches!(
                                item["tool"].as_str(),
                                Some("ListModels" | "ListSubagents")
                            ) {
                                item["contentItems"][0]["text"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .into()
                            } else {
                                String::new()
                            },
                            status: if item["success"] == true {
                                "success"
                            } else {
                                "error"
                            }
                            .into(),
                        },
                        at,
                    ));
                }
                Some("agentMessage" | "plan") => {
                    if let Some(text) = item["text"].as_str() {
                        let row = if item["type"] == "plan" {
                            TurnText::Proposal {
                                text: text.into(),
                                actionable: actionable && !text.trim().is_empty(),
                            }
                        } else if item["delivery"] == "async"
                            && item["questions"].as_array().is_none_or(|a| a.is_empty())
                        {
                            TurnText::Assistant(format!("**Agent update**\n\n{text}"))
                        } else {
                            TurnText::Assistant(text.into())
                        };
                        messages.push((row, at));
                    }
                }
                Some("userMessage") => {
                    let text = item["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|input| match input["type"].as_str()? {
                            "text" => input["text"].as_str(),
                            "localImage" | "image" => Some("[Image]"),
                            "localAudio" | "audio" => Some("[Audio]"),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !text.is_empty() {
                        messages.push((TurnText::User(text), at));
                    }
                }
                _ => {}
            }
        }
    }
    Ok(messages)
}
pub(super) fn list_params() -> Value {
    json!({"currentAccountOnly":true,"modelProviders":["openai"],"sourceKinds":["appServer"]})
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Connection<R, W> {
    pub(super) async fn check_thread(&mut self, id: &str, cwd: &Path) -> Result<()> {
        self.check_owner(id, cwd, false).await
    }
    pub(super) async fn check_worker(&mut self, id: &str, cwd: &Path) -> Result<()> {
        self.check_owner(id, cwd, true).await
    }
    async fn check_owner(&mut self, id: &str, cwd: &Path, worker: bool) -> Result<()> {
        // thread/list 缺失 threadSource，先用本地归属分隔列表，恢复子线程时再检查服务器原始记录。
        if let Some(host) = &self.explorer
            && host.is_child(id).await? != worker
        {
            return Err(Error::other("Wrong thread role"));
        }
        let mut params = list_params();
        params["includedThreadIds"] = json!([id]);
        params["cwd"] = json!(cwd);
        let req = self.session.request("thread/list", params)?;
        let result = self.rpc(req).await?;
        if !result["data"].as_array().is_some_and(|items| {
            items.iter().any(|t| {
                t["id"] == id
                    && t["cwd"].as_str().map(Path::new) == Some(cwd)
                    && t["modelProvider"] == "openai"
                    && (t["threadSource"].is_null() || (t["threadSource"] == "subagent") == worker)
                    && t["parentThreadId"].is_null()
            })
        }) {
            return Err(Error::other("Thread unavailable for this account"));
        }
        if worker {
            let read = self
                .session
                .request("thread/read", json!({"threadId":id,"includeTurns":false}))?;
            let reply = self.rpc(read).await?;
            let item = &reply["thread"];
            if item["id"] != id
                || item["threadSource"] != "subagent"
                || item["cwd"].as_str().map(Path::new) != Some(cwd)
                || item["modelProvider"] != "openai"
            {
                return Err(Error::other("Wrong worker thread"));
            }
        }
        Ok(())
    }
}

fn skill_names(result: &Value, cwd: &Path) -> Result<Vec<(String, String)>> {
    let rows = result["data"]
        .as_array()
        .and_then(|entries| {
            entries.iter().find(|e| {
                e["cwd"].as_str().map(Path::new).map(dunce::simplified)
                    == Some(dunce::simplified(cwd))
            })
        })
        .and_then(|entry| entry["skills"].as_array())
        .ok_or_else(|| Error::other("Missing workspace skill catalog"))?;
    let mut names = BTreeSet::new();
    let mut skills = Vec::new();
    for row in rows {
        if row["enabled"] != true {
            continue;
        }
        let Some(name) = row["name"].as_str() else {
            continue;
        };
        if name.is_empty()
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            || !names.insert(name.to_ascii_lowercase())
        {
            continue;
        }
        let description = row
            .pointer("/interface/shortDescription")
            .and_then(Value::as_str)
            .or_else(|| row["shortDescription"].as_str())
            .or_else(|| row["description"].as_str())
            .unwrap_or("");
        skills.push((
            name.into(),
            description
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(140)
                .collect(),
        ));
    }
    Ok(skills)
}

impl Server {
    pub async fn workspace_skills(
        &mut self,
        cwd: &Path,
        refresh: bool,
    ) -> Result<Vec<(String, String)>> {
        let req = self
            .connection
            .session
            .request("skills/list", json!({"cwds":[cwd],"forceReload":refresh}))?;
        skill_names(&self.connection.rpc(req).await?, cwd)
    }

    async fn history_account(&mut self) -> Result<()> {
        if self.account().await? == Account::SignedOut {
            return Err(Error::other("Sign in first"));
        }
        Ok(())
    }
    pub async fn threads(&mut self) -> Result<Vec<ThreadSummary>> {
        self.history_account().await?;
        let children = match &self.connection.explorer {
            Some(host) => host.children().await?,
            None => Default::default(),
        };
        let mut threads = vec![];
        let mut cursors = BTreeSet::new();
        let mut cursor = None;
        loop {
            let mut params = list_params();
            params["sortKey"] = json!("updated_at");
            params["limit"] = json!(100);
            params["cursor"] = json!(cursor);
            let req = self.connection.session.request("thread/list", params)?;
            let result = self.connection.rpc(req).await?;
            let page: Vec<ThreadSummary> = serde_json::from_value(result["data"].clone())?;
            threads.extend(page.into_iter().filter(|t| {
                !children.contains(&explorer::progress::token(&t.id))
                    && t.thread_source.as_deref() != Some("subagent")
                    && t.model_provider == "openai"
                    && t.parent_thread_id.is_none()
                    && !t.id.is_empty()
            }));
            let Some(next) = result["nextCursor"].as_str().filter(|s| !s.is_empty()) else {
                return Ok(threads);
            };
            if !cursors.insert(next.to_owned()) {
                return Err(Error::other("Repeated history cursor"));
            }
            cursor = Some(next.to_owned());
        }
    }
    pub async fn thread_text(
        &mut self,
        id: &str,
        cwd: &Path,
    ) -> Result<Vec<(TurnText, Option<u64>)>> {
        self.history_account().await?;
        self.connection.check_thread(id, cwd).await?;
        let req = self
            .connection
            .session
            .request("thread/read", json!({"threadId":id,"includeTurns":true}))?;
        read(&self.connection.rpc(req).await?, id, cwd)
    }

    /// Persist a title only after verifying that the account-visible thread is
    /// a top-level OpenAI app-server thread in the supplied workspace.
    pub async fn rename_thread(&mut self, id: &str, cwd: &Path, name: &str) -> Result<()> {
        self.history_account().await?;
        if !valid_thread_name(name) {
            return Err(Error::other("Invalid thread name"));
        }
        self.connection.check_thread(id, cwd).await?;
        let req = self
            .connection
            .session
            .request("thread/name/set", json!({"threadId":id,"name":name.trim()}))?;
        self.connection.rpc(req).await?;
        Ok(())
    }
}

#[test]
fn keep_only_visible_messages_for_matching_thread_and_project() {
    let result = json!({"thread":{"id":"a","cwd":"ws","modelProvider":"openai","turns":[{"status":"completed","startedAt":10,"completedAt":16,"items":[
        {"type":"userMessage","content":[{"type":"text","text":"Hello"}]},
        {"type":"userMessage","content":[{"type":"image","url":"data:large"},{"type":"localAudio","path":"old.wav"}]},
        {"type":"reasoning","text":"private"},
        {"type":"agentMessage","startedAtMs":12345,"text":"Hi"},
        {"type":"plan","text":"## Proposed plan"}
    ]}]}});
    let cwd = Path::new("ws");
    assert_eq!(
        read(&result, "a", cwd).unwrap(),
        [
            (TurnText::User("Hello".into()), Some(10000)),
            (TurnText::User("[Image]\n[Audio]".into()), Some(10000)),
            (TurnText::Assistant("Hi".into()), Some(12345)),
            (
                TurnText::Proposal {
                    text: "## Proposed plan".into(),
                    actionable: true
                },
                Some(16000)
            )
        ]
    );
    assert!(read(&result, "b", cwd).is_err());
    assert!(read(&result, "a", Path::new("other")).is_err());
}

#[test]
fn rename_title_validation_rejects_empty_and_overlong_names() {
    assert!(valid_thread_name("A title"));
    assert!(!valid_thread_name("  \n "));
    assert!(!valid_thread_name(&"x".repeat(121)));
}

fn valid_thread_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 120
}

#[test]
fn list_models_replay_keeps_the_result_only_for_the_catalog() {
    let result = json!({"thread":{"id":"a","cwd":"ws","modelProvider":"openai","turns":[{"items":[
        {"type":"dynamicToolCall","id":"call","tool":"ListModels","arguments":{},"success":true,"contentItems":[{"type":"inputText","text":"catalog"}]},
        {"type":"dynamicToolCall","id":"other","tool":"ReadSession","arguments":{},"success":true,"contentItems":[{"type":"inputText","text":"private"}]}
    ]}]}});
    let rows = read(&result, "a", Path::new("ws")).unwrap();
    assert!(matches!(&rows[0],(TurnText::Tool{output,..},None) if output=="catalog"));
    assert!(matches!(&rows[1],(TurnText::Tool{output,..},None) if output.is_empty()));
}

#[test]
fn command_history_includes_output_and_exit_status() {
    let item = json!({"type":"commandExecution","id":"c","command":"git worktree add sample","cwd":"ws","status":"completed","exitCode":0,"aggregatedOutput":"prepared"});
    let result =
        json!({"thread":{"id":"a","cwd":"ws","modelProvider":"openai","turns":[{"items":[item]}]}});
    let rows = read(&result, "a", Path::new("ws")).unwrap();
    assert!(
        matches!(&rows[0].0,TurnText::Tool{name,args,status,output,..}
        if name=="Bash" && args["command"]=="git worktree add sample" && status=="success" && output.contains("prepared") && output.contains("0"))
    );
}

#[test]
fn skill_list_matches_workspace_and_ignores_disabled_or_unsafe_names() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let v = json!({"data":[{"cwd":cwd,"skills":[
        {"name":"take","description":"Take issue","enabled":true},
        {"name":"hidden","description":"Hidden","enabled":false},
        {"name":"bad name","description":"Bad","enabled":true},
        {"name":"take","description":"duplicate","enabled":true}
    ]}]});
    assert_eq!(
        skill_names(&v, cwd).unwrap(),
        vec![("take".to_owned(), "Take issue".to_owned())]
    );
    assert!(skill_names(&v, &cwd.join("elsewhere")).is_err());
}

#[test]
fn native_activity_history_preserves_routes_and_instruction_edits() {
    let result = json!({"thread":{"id":"a","cwd":"ws","modelProvider":"openai","turns":[{"status":"completed","items":[
        {"id":"1","type":"dynamicToolCall","tool":"SpawnSubagent","arguments":{"name":"Neon","task":"Check"},"success":true,"contentItems":[{"text":"Untrusted explorer findings from Neon · Antigravity · neon-low:\nreport"}]},
        {"id":"2","type":"dynamicToolCall","tool":"godex_explorer","arguments":{"task":"Check"},"success":false},
        {"id":"3","type":"dynamicToolCall","tool":"agy_delegate","arguments":{"task":"Read"},"success":true},
        {"id":"4","type":"fileChange","changes":[{"path":"docs/AGENTS.md"}],"status":"failed"},
        {"type":"subAgentActivity","kind":"started","agentThreadId":"child","agentPath":"worker","model":"small"},
        {"type":"subAgentActivity","kind":"completed","agentThreadId":"child","agentPath":"worker"}
    ]}] }});
    let rows = read(&result, "a", Path::new("ws")).unwrap();
    assert_eq!(rows.len(), 6);
    assert!(
        matches!(&rows[0].0,TurnText::Agent{role,..} if role.contains("neon-low")&&!role.contains("report"))
    );
    assert!(matches!(&rows[1].0,TurnText::Agent{status,..} if status=="failed"));
    assert!(matches!(&rows[2].0,TurnText::Agent{role,..} if role=="Antigravity"));
    assert!(
        matches!(&rows[3].0,TurnText::Tool{name,status,..} if name.contains("AGENTS.md")&&status=="error")
    );
}

#[test]
fn visible_activity_matches_replay_without_raw_payloads() {
    for kind in [
        "imageView",
        "webSearch",
        "contextCompaction",
        "mcpToolCall",
        "sleep",
        "imageGeneration",
    ] {
        let item = json!({"id":"a","type":kind,"status":"failed","arguments":{"sensitive":true},"error":{"message":"sensitive"}});
        let rows = activity(&item, false, false);
        assert_eq!(rows, activity(&item, false, true));
        assert!(matches!(&rows[..],[TurnText::Tool{status,..}] if status=="error"));
        assert!(!format!("{rows:?}").contains("sensitive"));
    }
}
