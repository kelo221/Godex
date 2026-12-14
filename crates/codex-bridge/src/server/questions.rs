use super::*;
mod mcp;
pub use mcp::McpPrompt;
use tokio::sync::oneshot;

#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
pub struct AsyncQuestion {
    pub title: String,
    pub options: Option<Vec<String>>,
}

#[derive(Debug)]
pub struct PlanQuestion {
    pub mcp: Option<McpPrompt>,
    pub approval: Option<String>,
    pub questions: Vec<Value>,
    pub reply: oneshot::Sender<Value>,
}

impl PartialEq for PlanQuestion {
    fn eq(&self, other: &Self) -> bool {
        self.approval == other.approval && self.questions == other.questions
    }
}
impl Eq for PlanQuestion {}

pub(super) struct Waiting {
    mcp: bool,
    approval: bool,
    id: Value,
    receiver: oneshot::Receiver<Value>,
}

impl Waiting {
    pub(super) fn for_turn(
        message: &Value,
        thread: &str,
        turn: &str,
        mode: crate::ChatMode,
        files: &BTreeMap<String, String>,
    ) -> Option<(Self, PlanQuestion)> {
        if message["method"] == "mcpServer/elicitation/request" {
            return Self::elicitation(message, thread, turn);
        }
        Self::open(message, thread, turn).or_else(|| {
            if !matches!(mode, crate::ChatMode::Ask | crate::ChatMode::AutoReview) {
                return None;
            }
            let paths = files
                .get(message["params"]["itemId"].as_str()?)
                .map(String::as_str);
            Self::approval(message, thread, turn, paths)
        })
    }
    pub(super) fn open(message: &Value, thread: &str, turn: &str) -> Option<(Self, PlanQuestion)> {
        let params = &message["params"];
        let id = &message["id"];
        if message["method"] != "item/tool/requestUserInput"
            || params["threadId"] != thread
            || params["turnId"] != turn
            || !params["itemId"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
            || !(id.is_i64() || id.as_str().is_some_and(|s| !s.trim().is_empty()))
        {
            return None;
        }
        let questions = params["questions"].as_array()?;
        if questions.is_empty() || questions.len() > 32 {
            return None;
        }
        let mut keys = BTreeSet::new();
        for question in questions {
            let key = question["id"].as_str()?;
            if key.trim().is_empty()
                || !keys.insert(key)
                || question.get("isSecret").is_some_and(|v| v != false)
                || question["question"].as_str()?.trim().is_empty()
                || !question["header"].is_string()
            {
                return None;
            }
            if !question["options"].is_null() {
                let options = question["options"].as_array()?;
                if options.len() > 128
                    || options.iter().any(|o| {
                        o["label"].as_str().is_none_or(|s| s.trim().is_empty())
                            || !o["description"].is_string()
                    })
                {
                    return None;
                }
            }
        }
        let (reply, receiver) = oneshot::channel();
        Some((
            Self {
                mcp: false,
                approval: false,
                id: id.clone(),
                receiver,
            },
            PlanQuestion {
                mcp: None,
                approval: None,
                questions: questions.clone(),
                reply,
            },
        ))
    }

    pub(super) fn approval(
        message: &Value,
        thread: &str,
        turn: &str,
        paths: Option<&str>,
    ) -> Option<(Self, PlanQuestion)> {
        let p = &message["params"];
        let id = &message["id"];
        if p["threadId"] != thread
            || p["turnId"] != turn
            || p["itemId"].as_str()?.trim().is_empty()
            || !(id.is_i64() || id.as_str().is_some_and(|s| !s.trim().is_empty()))
        {
            return None;
        }
        let mut lines = vec![];
        match message["method"].as_str()? {
            "item/commandExecution/requestApproval" => {
                if !p["availableDecisions"].is_null()
                    && !p["availableDecisions"]
                        .as_array()?
                        .iter()
                        .any(|d| d == "accept")
                {
                    return None;
                }
                if let Some(cmd) = p["command"].as_str().filter(|s| !s.trim().is_empty()) {
                    lines.push(cmd.to_string());
                }
                if let Some(host) = p["networkApprovalContext"]["host"].as_str() {
                    lines.push(format!("Network · {host}"));
                }
                if lines.is_empty() {
                    return None;
                }
                if let Some(cwd) = p["cwd"].as_str() {
                    lines.push(format!("Directory · {cwd}"));
                }
                if !p["additionalPermissions"].is_null() {
                    lines.push(format!(
                        "Additional permissions · {}",
                        p["additionalPermissions"]
                    ));
                }
            }
            "item/fileChange/requestApproval" => {
                if let Some(paths) = paths {
                    lines.push(format!("File changes · {paths}"));
                }
                if let Some(root) = p["grantRoot"].as_str() {
                    lines.push(format!("Write access · {root}"));
                }
                if lines.is_empty() {
                    lines.push("File changes outside the workspace (paths unavailable)".into());
                }
            }
            _ => return None,
        }
        if let Some(reason) = p["reason"].as_str() {
            lines.push(reason.to_owned());
        }
        let (reply, receiver) = oneshot::channel();
        Some((
            Self {
                mcp: false,
                approval: true,
                id: id.clone(),
                receiver,
            },
            PlanQuestion {
                questions: vec![],
                mcp: None,
                approval: Some(lines.join("\n")),
                reply,
            },
        ))
    }

    pub(super) fn resolved(&self, message: &Value, thread: &str) -> bool {
        message["method"] == "serverRequest/resolved"
            && message["params"]["threadId"] == thread
            && message["params"]["requestId"] == self.id
    }

    pub(super) async fn response(&mut self) -> Value {
        let result = (&mut self.receiver)
            .await
            .unwrap_or_else(|_| json!({"answers":{}}));
        if self.mcp {
            let result = if matches!(
                result["action"].as_str(),
                Some("accept" | "decline" | "cancel")
            ) {
                result
            } else {
                json!({"action":"cancel","content":null,"_meta":null})
            };
            return json!({"id":self.id,"result":result});
        }
        if self.approval {
            let decision = if result["decision"] == "accept" {
                "accept"
            } else {
                "decline"
            };
            return json!({"id":self.id,"result":{"decision":decision}});
        }
        json!({"id":self.id,"result":result})
    }
}
