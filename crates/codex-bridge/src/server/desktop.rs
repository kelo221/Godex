//! Desktop capabilities are private to the foreground connection. Saved tool
//! definitions do not grant permission to execute a call on a later turn.
use super::*;
use tokio::{sync::oneshot, task::JoinSet};

#[derive(Default, Clone, Copy)]
pub struct DesktopTools {
    pub voice: bool,
    pub search: bool,
    pub diagnostics: bool,
    pub review: bool,
    pub extra: &'static [Value],
}

impl Server {
    pub fn set_desktop_tools(&mut self, tools: DesktopTools) {
        self.connection.desktop = tools;
    }
}

impl DesktopTools {
    pub(super) fn specs(self) -> Vec<Value> {
        let mut tools = Vec::new();
        if self.voice {
            tools.push(json!({"type":"function","name":"Speak",
            "description":"Speak one short plain English sentence aloud on the user's PC. Use done for a concise completion summary, attention for a decision, planReady for a proposed plan, info only for rare progress updates. Keep the written answer too. Never speak secrets.",
            "inputSchema":{"type":"object","properties":{"message":{"type":"string","minLength":1,"maxLength":300},"kind":{"type":"string","enum":["attention","done","planReady","info"]}},"required":["message","kind"],"additionalProperties":false}}));
        }
        if self.search {
            let common = json!({"maxResults":{"type":"integer","minimum":1,"maximum":100},"cursor":{"type":"string","maxLength":64}});
            let mut find = common.clone();
            find["query"] = json!({"type":"string","minLength":1,"maxLength":500});
            tools.push(json!({"type":"function","name":"FindFiles","description":"FFF fuzzy file name search in this workspace. Prefer over shell file discovery. Supports src/ *.rs !test git:modified and cursor pagination.",
            "inputSchema":{"type":"object","properties":find,"required":["query"],"additionalProperties":false}}));
            let mut search = common;
            search["query"] = json!({"type":"string","minLength":1,"maxLength":1000});
            search["patterns"] = json!({"type":"array","minItems":1,"maxItems":20,"items":{"type":"string","minLength":1,"maxLength":500}});
            search["constraints"] = json!({"type":"string","maxLength":500});
            search["context"] = json!({"type":"integer","minimum":0,"maximum":20});
            search["output_mode"] =
                json!({"type":"string","enum":["content","files_with_matches","count"]});
            tools.push(json!({"type":"function","name":"SearchCode","description":"FFF workspace content search. Prefer over shell grep. Pass exactly one of query (text or Rust regex) or patterns (literal OR). Optional constraints like src/ *.rs !test, context lines and cursor.",
            "inputSchema":{"type":"object","properties":search,"additionalProperties":false}}));
        }
        tools.extend(
            self.extra
                .iter()
                .filter(|t| t["name"] != "Diagnostics" || self.diagnostics)
                .cloned(),
        );
        tools
    }
    fn enabled(self, name: &str) -> bool {
        match name {
            "Speak" => self.voice,
            "FindFiles" | "SearchCode" => self.search,
            _ => {
                (name != "Diagnostics" || self.diagnostics)
                    && self.extra.iter().any(|t| t["name"] == name)
            }
        }
    }
}

#[derive(Debug)]
pub struct DesktopCall {
    pub subagents: Value,
    pub key: String,
    pub name: String,
    pub args: Value,
    pub workspace: PathBuf,
    pub reply: oneshot::Sender<(bool, String)>,
}
impl PartialEq for DesktopCall {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.name == other.name
            && self.args == other.args
            && self.workspace == other.workspace
    }
}
impl Eq for DesktopCall {}

#[derive(Default)]
pub(super) struct Calls {
    pending: BTreeMap<String, (String, Value)>,
    used: BTreeSet<String>,
    work_since_info: Option<u8>,
    pub jobs: JoinSet<(String, String, Value)>,
}

impl Calls {
    pub fn observe(&mut self, method: &str, item: &Value, tools: DesktopTools) {
        let Some(key) = item["id"].as_str().filter(|s| !s.is_empty()) else {
            return;
        };
        if method == "item/completed" {
            self.pending.remove(key);
            if item["tool"] != "Speak"
                && matches!(
                    item["type"].as_str(),
                    Some(
                        "dynamicToolCall"
                            | "commandExecution"
                            | "fileChange"
                            | "mcpToolCall"
                            | "webSearch"
                    )
                )
                && let Some(n) = &mut self.work_since_info
            {
                *n = n.saturating_add(1);
            }
        }
        if method == "item/started"
            && item["type"] == "dynamicToolCall"
            && item["status"] == "inProgress"
            && item["namespace"].is_null()
            && let Some(name) = item["tool"].as_str()
            && tools.enabled(name)
            && self.pending.len() < 32
            && !self.used.contains(key)
            && item["arguments"].is_object()
            && item["arguments"].to_string().len() <= 65536
        {
            self.pending
                .entry(key.into())
                .or_insert_with(|| (name.into(), item["arguments"].clone()));
        }
    }

    pub fn admit(
        &mut self,
        msg: &Value,
        thread: &str,
        turn: &str,
        workspace: &Path,
    ) -> Option<Option<DesktopCall>> {
        let p = &msg["params"];
        let key = p["callId"].as_str()?;
        let (name, args) = self.pending.get(key)?;
        if msg["method"] != "item/tool/call"
            || p["threadId"] != thread
            || p["turnId"] != turn
            || !(msg["id"].is_i64() || msg["id"].as_str().is_some_and(|s| !s.is_empty()))
            || !p["namespace"].is_null()
            || p["tool"] != *name
            || p["arguments"] != *args
            || self.jobs.len() >= 32
        {
            return None;
        }
        let (name, args) = self.pending.remove(key)?;
        self.used.insert(key.into());
        let mut denial = None;
        if name == "Speak" {
            if !valid_speech(&args) {
                denial = Some("Invalid Speak message or kind.");
            } else if args["kind"] == "info" {
                if self.work_since_info.is_some_and(|n| n < 3) {
                    denial = Some("tooSoon");
                } else {
                    self.work_since_info = Some(0);
                }
            }
        }
        let (reply, rx) = oneshot::channel::<(bool, String)>();
        let id = msg["id"].clone();
        let call_id = key.to_owned();
        let tool = name.clone();
        self.jobs.spawn(async move{
            let (ok,text)=rx.await.unwrap_or_else(|_|(false,"Desktop tool unavailable.".into()));
            (call_id,tool,json!({"id":id,"result":{"success":ok,"contentItems":[{"type":"inputText","text":text}]}}))
        });
        if let Some(reason) = denial {
            let _ = reply.send((false, reason.to_owned()));
            return Some(None);
        }
        Some(Some(DesktopCall {
            subagents: Value::Null,
            key: key.into(),
            name,
            args,
            workspace: workspace.into(),
            reply,
        }))
    }
}
pub(super) fn valid_speech(args: &Value) -> bool {
    args.as_object().is_some_and(|o| o.len() == 2)
        && args["message"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && s.encode_utf16().count() <= 300)
        && matches!(
            args["kind"].as_str(),
            Some("attention" | "info" | "done" | "planReady")
        )
}

/// One serialized request stream per index, isolated from the Codex RPC transport.
pub struct SearchIndex {
    child: Child,
    output: BufReader<ChildStdout>,
}
impl SearchIndex {
    pub fn path() -> Result<PathBuf> {
        let exe = std::env::current_exe()?;
        Ok(exe
            .parent()
            .ok_or_else(|| Error::other("Missing executable directory"))?
            .join("codex")
            .join(format!("godex-fff{}", std::env::consts::EXE_SUFFIX)))
    }

    pub async fn serve(workspace: PathBuf, mut rx: tokio::sync::mpsc::Receiver<DesktopCall>) {
        let mut index: Option<Self> = None;
        while let Ok(Some(call)) = timeout(Duration::from_secs(60), rx.recv()).await {
            if call.reply.is_closed()
                || call.workspace != workspace
                || !matches!(
                    call.name.as_str(),
                    "FindFiles" | "SearchCode" | "Diagnostics" | "ProjectDiagnostics"
                )
            {
                continue;
            }
            let result = timeout(Duration::from_secs(35), async {
                if index.is_none() {
                    index = Some(Self::open(&workspace)?);
                }
                index.as_mut().unwrap().query(&call.name, &call.args).await
            })
            .await;
            let response = match result {
                Ok(Ok(response)) => response,
                _ => {
                    index = None;
                    (
                        false,
                        "FFF unavailable. Check the index helper or narrow the search.".into(),
                    )
                }
            };
            let _ = call.reply.send(response);
        }
    }

    fn open(workspace: &Path) -> Result<Self> {
        if !workspace.is_absolute() {
            return Err(Error::other("Expected absolute workspace"));
        }
        let exe = Self::path()?;
        let mut command = Command::new(&exe);
        command.current_dir(exe.parent().unwrap()).env_clear();
        for key in [
            "SystemRoot",
            "WINDIR",
            "TEMP",
            "TMP",
            "TMPDIR",
            "LOCALAPPDATA",
            "HOME",
            "USERPROFILE",
            "PATH",
            "LANG",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        let mut child = command
            .arg("--stdio")
            .arg(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let output = BufReader::new(child.stdout.take().unwrap());
        Ok(Self { child, output })
    }

    async fn query(&mut self, name: &str, args: &Value) -> Result<(bool, String)> {
        let mut request = serde_json::to_vec(&json!({"name":name,"args":args}))?;
        request.push(b'\n');
        let stdin = self.child.stdin.as_mut().unwrap();
        stdin.write_all(&request).await?;
        stdin.flush().await?;
        let mut bytes = Vec::new();
        (&mut self.output)
            .take(131072)
            .read_until(b'\n', &mut bytes)
            .await?;
        if bytes.last() != Some(&b'\n') {
            return Err(Error::other("Invalid FFF frame"));
        }
        let response: Value = serde_json::from_slice(&bytes)?;
        match (response["ok"].as_bool(), response["text"].as_str()) {
            (Some(ok), Some(text)) if text.len() <= 20000 => Ok((ok, text.into())),
            _ => Err(Error::other("Invalid FFF reply")),
        }
    }
}

pub(super) fn clean_diagnostics(text: &str) -> bool {
    let Ok(data) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    data["truncated"] != true
        && data["files"].as_array().is_some_and(|files| {
            !files.is_empty()
                && files.iter().all(|f| {
                    f["errorCount"] == 0
                        && f["timedOut"] != true
                        && (f["check"] == "syntax"
                            || (f["availability"] == "ok"
                                && matches!(
                                    f["check"].as_str(),
                                    Some("complete" | "not_supported")
                                )))
                })
        })
}
