use serde_json::Value;
use std::path::Path;
// agy 将 MCP 读取也标为 execute。不能凭标题或类别放行，必须校验服务器、工具和完整参数。
fn graph_call<'a>(call: &'a Value, status: &str) -> Option<&'a Value> {
    let args = &call["rawInput"];
    if call["sessionUpdate"] != "tool_call"
        || call["name"] != "call_mcp_tool"
        || call["kind"] != "execute"
        || call["status"] != status
        || &call["args"] != args
        || args.as_object()?.len() != 3
        || args["ServerName"] != "codegraph"
    {
        return None;
    }
    let params = args["Arguments"].as_object()?;
    let (required, allowed): (&str, &[&str]) = match args["ToolName"].as_str()? {
        "codegraph_explore" => ("query", &["query", "maxFiles"]),
        "codegraph_search" => ("query", &["query", "kind", "limit"]),
        "codegraph_node" => (
            "node",
            &[
                "symbol",
                "file",
                "includeCode",
                "offset",
                "limit",
                "symbolsOnly",
                "line",
            ],
        ),
        "codegraph_callers" | "codegraph_callees" => {
            ("symbol", &["symbol", "file", "limit", "offset"])
        }
        "codegraph_impact" => ("symbol", &["symbol", "file", "depth"]),
        "codegraph_files" => (
            "",
            &["path", "pattern", "format", "includeMetadata", "maxDepth"],
        ),
        "codegraph_status" => ("", &[]),
        _ => return None,
    };
    if required == "node" {
        if !params.contains_key("symbol") && !params.contains_key("file") {
            return None;
        }
    } else if !required.is_empty() && !params.contains_key(required) {
        return None;
    }
    for (key, value) in params {
        let k = key.as_str();
        if k != "projectPath" && !allowed.contains(&k) {
            return None;
        }
        let valid = match k {
            "limit" | "offset" | "line" | "maxDepth" | "maxFiles" | "depth" => {
                value.as_u64().is_some_and(|n| n <= 1_000_000)
            }
            "includeCode" | "symbolsOnly" | "includeMetadata" => value.is_boolean(),
            _ => value
                .as_str()
                .is_some_and(|v| !v.trim().is_empty() && v.len() <= 8192 && !v.contains('\0')),
        };
        if !valid {
            return None;
        }
    }
    Some(args)
}

// projectPath 可以指向当前仓库里的工作树。解析实际目录后再次检查，防止链接跳到仓库外。
async fn scoped(args: &Value, cwd: &Path) -> Option<()> {
    let params = &args["Arguments"];
    let mut root = dunce::simplified(cwd).to_owned();
    for field in ["projectPath", "file", "path"] {
        let Some(value) = params[field].as_str() else {
            continue;
        };
        let path = Path::new(value);
        if path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return None;
        }
        let candidate = root.join(path);
        if !dunce::simplified(&candidate).starts_with(&root) {
            return None;
        }
        let mut probe = candidate.as_path();
        loop {
            match tokio::fs::canonicalize(probe).await {
                Ok(real) => {
                    if !dunce::simplified(&real).starts_with(&root) {
                        return None;
                    }
                    if field == "projectPath" {
                        if !tokio::fs::metadata(&real).await.ok()?.is_dir() {
                            return None;
                        }
                        root = dunce::simplified(&real).to_owned();
                    }
                    break;
                }
                Err(e) if field != "projectPath" && e.kind() == std::io::ErrorKind::NotFound => {
                    probe = probe.parent()?
                }
                _ => return None,
            }
        }
    }
    Some(())
}
#[derive(Default)]
pub(super) struct GraphPermissions {
    calls: std::collections::BTreeMap<String, Option<Value>>,
}

impl GraphPermissions {
    pub(super) fn observe(&mut self, call: &Value) {
        let Some(id) = call["toolCallId"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256)
        else {
            return;
        };
        if let Some(previous) = self.calls.get_mut(id) {
            // agy 在申请授权前会发 pending 更新。仅保留同一调用，最终仍核对完整请求。
            if call["sessionUpdate"] == "tool_call_update" && call["status"] == "pending" {
                return;
            }
            *previous = None;
        } else if self.calls.len() < 256
            && let Some(query) = graph_call(call, "in_progress")
        {
            self.calls.insert(id.into(), Some(query.clone()));
        }
    }

    pub(super) async fn take_once<'a>(&mut self, params: &'a Value, cwd: &Path) -> Option<&'a str> {
        let call = &params["toolCall"];
        let expected = self.calls.get_mut(call["toolCallId"].as_str()?)?.take()?;
        if graph_call(call, "pending")? != &expected {
            return None;
        }
        scoped(&expected, cwd).await?;
        let options = params["options"].as_array()?;
        let mut grants = options.iter().filter(|o| o["kind"] == "allow_once");
        let id = grants.next()?["optionId"].as_str()?;
        if id.trim().is_empty()
            || grants.next().is_some()
            || options.iter().filter(|o| o["optionId"] == id).count() != 1
        {
            return None;
        }
        Some(id)
    }
}
