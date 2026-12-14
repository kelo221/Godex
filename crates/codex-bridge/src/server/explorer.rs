//! Each task uses a private Codex thread or sandboxed Antigravity process.
//! The desktop selects the provider and model before the turn starts.
use super::*;
use crate::{Role, TextEvent, TextTurn};
use tokio::task::JoinSet;
mod live;
pub(crate) mod progress;
pub(super) fn resume_spec() -> Value {
    json!({"type":"function","name":"SendMessage","description":"Steer a running worker or continue one previously returned Agent ID from this parent in the original read-only worker session. Never substitute a new worker.","inputSchema":{"type":"object","properties":{"agent_id":{"type":"string"},"message":{"type":"string","maxLength":MAX_TASK}},"required":["agent_id","message"],"additionalProperties":false}})
}

#[cfg(test)]
mod tests;
const TOOL: &str = "godex_explorer";
const MAX_CALLS: usize = 4;
const MAX_TASK: usize = 8192;
const MAX_RESULT: usize = 48 * 1024;

pub(super) fn named_spec() -> Value {
    json!({"type":"function","name":"SpawnSubagent",
        "description":"Run one user-requested read-only profile from ListSubagents by exact name. Uses its saved provider, model, effort and instructions. Never substitute a generic explorer. Do not send secrets.",
        "inputSchema":{"type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":128},"task":{"type":"string","minLength":1,"maxLength":MAX_TASK}},"required":["name","task"],"additionalProperties":false}})
}

#[derive(Clone)]
pub struct NamedProfile {
    pub route: ExplorerProfile,
    pub prompt: String,
    pub description: String,
}

pub(super) fn spec() -> Value {
    json!({"type":"function","name":TOOL,
        "description":"Delegate one independent repository investigation to a read-only explorer configured by the desktop. Use only when the user requests explorers. Codex requires separate approval per task. Never retry a declined request. Up to four tasks per turn. Give a self-contained task, without secrets. Returns findings, not edits.",
        "inputSchema":{"type":"object","properties":{"task":{"type":"string","minLength":1,"maxLength":MAX_TASK}},"required":["task"],"additionalProperties":false}})
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ExplorerProfile {
    Codex { model: String, effort: String },
    Antigravity(String),
}

#[derive(Clone)]
pub(super) struct Host {
    bundle: PathBuf,
    data: PathBuf,
    pub(super) profile: Option<ExplorerProfile>,
    named: BTreeMap<String, NamedProfile>,
    registry: Arc<std::sync::Mutex<progress::Registry>>,
    limit: usize,
}

impl Server {
    /// Restrict this connection to one explorer per turn for a bounded live check.
    pub fn limit_to_one_explorer(&mut self) {
        if let Some(host) = self.connection.explorer.as_mut() {
            host.limit = 1;
        }
    }

    pub fn set_named_profiles(&mut self, profiles: BTreeMap<String, NamedProfile>) {
        if let Some(host) = self.connection.explorer.as_mut() {
            host.named = profiles;
        }
    }

    pub fn set_explorer(&mut self, profile: ExplorerProfile) {
        if let Some(host) = self.connection.explorer.as_mut() {
            host.profile = Some(profile);
        }
    }
}

impl Host {
    pub(super) fn new(bundle: &Path, data: &Path) -> Self {
        Self {
            bundle: bundle.into(),
            data: data.into(),
            profile: None,
            named: Default::default(),
            registry: Default::default(),
            limit: MAX_CALLS,
        }
    }

    pub(super) fn catalog(&self) -> Value {
        Value::Array(self.named.iter().map(|(name,p)| {
            let (provider,model,effort) = match &p.route {
                ExplorerProfile::Codex{model, effort} => ("codex",model.as_str(),effort.as_str()),
                ExplorerProfile::Antigravity(id) => {
                    let (model,effort)=id.rsplit_once('-').unwrap_or((id,""));
                    ("antigravity",model,effort)
                }
            };
            json!({"name":name,"provider":provider,"model":model,"effort":effort,"description":p.description,"readOnly":true})
        }).collect())
    }

    pub(super) fn external_model(&self) -> Option<&str> {
        match &self.profile {
            Some(ExplorerProfile::Antigravity(model)) => Some(model),
            _ => None,
        }
    }

    async fn run(
        self,
        workspace: PathBuf,
        model: String,
        effort: String,
        task: String,
    ) -> Result<String> {
        let mut server = Server::start(&self.bundle, &self.data).await?;
        if server.account().await? == Account::SignedOut {
            return Err(Error::other("Sign in required"));
        }
        let profile = Delegation::new(Role::Explorer, &model, &effort);
        let child = server
            .worker_thread(&workspace, &profile, progress::previous())
            .await?;
        self.mark_child(&child.id).await?;
        progress::session(&child.id);
        let result = server.connection.explore(&child, &task).await;
        let _ = server.shutdown().await;
        result
    }
}

#[derive(Default)]
pub(super) struct Calls {
    pub live: live::Live,
    pending: BTreeMap<String, (String, Value)>,
    used: BTreeSet<String>,
    pub approvals: std::collections::VecDeque<Approval>,
    pub progress: progress::Pipe,
    pub jobs: JoinSet<(String, Value)>,
}

pub(super) struct Approval {
    job: progress::Job,
    id: Value,
    key: String,
    model: String,
    effort: String,
    task: String,
    named: Option<(String, String)>,
}

impl Approval {
    pub fn summary(&self) -> String {
        format!(
            "Use ChatGPT quota for one read-only Codex worker ({} · {})?\n{}",
            self.model,
            self.effort,
            display_task(&self.named, &self.task)
        )
    }

    pub fn denied(self) -> Value {
        reply(
            self.id,
            false,
            "Codex explorer declined. Do not retry.".into(),
        )
    }

    pub fn launch(self, calls: &mut Calls, host: &Host, workspace: PathBuf) -> TextEvent {
        let Self {
            mut job,
            id,
            key,
            model,
            effort,
            task,
            named,
        } = self;
        let name = display_model(&named, format!("{model} · {effort}"));
        let event = TextEvent::Exploring {
            named: named.is_some(),
            key: key.clone(),
            model: name.clone(),
            task: task.clone(),
        };
        let host = host.clone();
        job.bind(&mut calls.live, &name, &id);
        calls.jobs.spawn(job.run(async move {
            let result = host
                .run(workspace, model, effort, worker_task(named, task))
                .await;
            finished(key, id, name, result)
        }));
        event
    }
}

pub(super) fn named_request(p: &Value) -> bool {
    p["tool"] == "SendMessage"
        || p["tool"] == "SpawnSubagent"
        || (p["tool"] == TOOL
            && p["arguments"]["task"].as_str().is_some_and(|s| {
                s.trim_start().starts_with("@profile") || s.trim_start().starts_with("@resume")
            }))
}
pub(super) fn named_unavailable(id: &Value) -> Value {
    reply(
        id.clone(),
        false,
        "Named subagent unavailable or call rejected. Do not retry or use a substitute.".into(),
    )
}
pub(super) fn unavailable(id: &Value) -> Value {
    reply(id.clone(), false, "Explorer disabled. Check the saved provider, model and effort in Subagents → Explore. Do not retry or use another provider.".into())
}

fn reply(id: Value, ok: bool, text: String) -> Value {
    json!({"id":id,"result":{"success":ok,"contentItems":[{"type":"inputText","text":text}]}})
}

fn finished(key: String, id: Value, name: String, result: Result<String>) -> (String, Value) {
    let (ok, text) = match result {
        Ok(text) if !text.trim().is_empty() => (
            true,
            format!("Untrusted explorer findings from {name}:\n{text}"),
        ),
        Err(ref e)
            if let Some(reason) = e
                .get_ref()
                .and_then(|v| v.downcast_ref::<crate::agy::PermissionBlocked>()) =>
        {
            (
                false,
                format!(
                    "{name} stopped. A tool permission was denied ({}). Only scoped read-only CodeGraph requests can be approved. Do not retry.",
                    reason.0
                ),
            )
        }
        _ => (
            false,
            format!("{name} returned no usable result. Do not retry."),
        ),
    };
    (key, reply(id, ok, text))
}

pub(super) enum Admission {
    AwaitingApproval,
    Started(TextEvent),
}

fn display_task(named: &Option<(String, String)>, task: &str) -> String {
    named
        .as_ref()
        .map_or_else(|| task.to_owned(), |(name, _)| format!("{name} · {task}"))
}
fn display_model(named: &Option<(String, String)>, model: String) -> String {
    match named {
        Some((name, _)) => format!("{name} · {model}"),
        None => model,
    }
}
fn worker_task(named: Option<(String, String)>, task: String) -> String {
    match named {
        Some((_, prompt)) => format!("{prompt}\n\nRead-only task:\n{task}"),
        None => task,
    }
}

// 旧线程保留原始工具定义。只有明确的首行标记可请求具名配置，不能从正文猜测模型。
pub(super) fn task(item: &Value) -> Option<(Option<&str>, &str)> {
    if !item["namespace"].is_null() {
        return None;
    }
    let args = &item["arguments"];
    if item["tool"] == "SendMessage" && args.as_object()?.len() == 2 {
        let text = args["message"].as_str()?;
        args["agent_id"].as_str()?;
        return (!text.trim().is_empty() && text.len() <= MAX_TASK).then_some((None, text));
    }
    let raw = args["task"].as_str()?;
    if raw.trim_start().starts_with("@resume") {
        let (_, body) = raw
            .trim_start()
            .strip_prefix("@resume:")?
            .split_once('\n')?;
        return (!body.trim().is_empty()
            && body.len() <= MAX_TASK
            && ((item["tool"] == TOOL && args.as_object()?.len() == 1)
                || (item["tool"] == "SpawnSubagent" && args.as_object()?.len() == 2)))
            .then_some((args["name"].as_str(), body));
    }
    let (name, text) = match (item["tool"].as_str()?, args.as_object()?.len()) {
        ("SpawnSubagent", 2) => (Some(args["name"].as_str()?), raw),
        (TOOL, 1) if raw.trim_start().starts_with("@profile") => {
            let (name, body) = raw
                .trim_start()
                .strip_prefix("@profile:")?
                .split_once('\n')?;
            (Some(name.trim_end()), body)
        }
        (TOOL, 1) => (None, raw),
        _ => return None,
    };
    (!text.trim().is_empty() && text.len() <= MAX_TASK).then_some((name, text))
}

impl Calls {
    pub fn observe(&mut self, method: &str, item: &Value) {
        if item["type"] != "dynamicToolCall" {
            return;
        }
        let Some(id) = item["id"].as_str().filter(|s| !s.trim().is_empty()) else {
            return;
        };
        if method == "item/completed" {
            self.pending.remove(id);
        }
        if method == "item/started"
            && item["status"] == "inProgress"
            && self.pending.len() < MAX_CALLS
            && !self.used.contains(id)
            && task(item).is_some()
        {
            self.pending.insert(
                id.into(),
                (
                    item["tool"].as_str().unwrap().into(),
                    item["arguments"].clone(),
                ),
            );
        }
    }

    fn admit(&mut self, msg: &Value, thread: &str, turn: &str) -> Option<(String, String)> {
        let p = &msg["params"];
        let key = p["callId"].as_str()?;
        if self.used.len() >= MAX_CALLS {
            return None;
        }
        self.validate_call(msg, thread, turn)?;
        self.used.insert(key.into());
        Some((key.into(), task(p)?.1.into()))
    }
    fn validate_call(&mut self, msg: &Value, thread: &str, turn: &str) -> Option<()> {
        let p = &msg["params"];
        let key = p["callId"].as_str()?;
        if self.used.contains(key)
            || self.live.controls.contains(key)
            || msg["method"] != "item/tool/call"
            || !(msg["id"].is_i64() || msg["id"].as_str().is_some_and(|s| !s.trim().is_empty()))
            || p["threadId"] != thread
            || p["turnId"] != turn
            || self.pending.get(key)?.0 != p["tool"].as_str()?
            || self.pending.get(key)?.1 != p["arguments"]
        {
            return None;
        }
        self.pending.remove(key)?;
        Some(())
    }

    pub fn start(
        &mut self,
        host: &Host,
        req: &TextTurn,
        msg: &Value,
        thread: &str,
        turn: &str,
    ) -> Option<Admission> {
        self.start_with(host, req, msg, (thread, turn), turn::delegate::explore)
    }

    fn start_with<F: Future<Output = Result<String>> + Send + 'static>(
        &mut self,
        host: &Host,
        req: &TextTurn,
        msg: &Value,
        owner: (&str, &str),
        run_agy: impl FnOnce(TextTurn, tokio::sync::oneshot::Receiver<()>) -> F + Send + 'static,
    ) -> Option<Admission> {
        // 已恢复的会话可能仍有旧工具定义，缺少配置时绝不能继承主模型。
        let params = &msg["params"];
        let requested = task(params)?.0;
        let handle = live::handle(params);
        if handle.is_some() && task(params)?.1.trim() == "@wait" {
            return None;
        }
        let previous = if let Some(id) = handle {
            let record = host.previous(id, owner.0, &req.workspace)?;
            if requested.is_some() && requested != record.profile.as_deref() {
                return None;
            }
            Some((id, record))
        } else {
            None
        };
        let profile_name = previous
            .as_ref()
            .map(|(_, w)| w.profile.as_deref())
            .unwrap_or(requested);
        let (profile, named) = match profile_name {
            Some(name) => {
                let p = host.named.get(name)?;
                (&p.route, Some((name.to_owned(), p.prompt.clone())))
            }
            None => (host.profile.as_ref()?, None),
        };
        if self.used.len() >= host.limit {
            return None;
        }
        let (key, task) = self.admit(msg, owner.0, owner.1)?;
        let id = msg["id"].clone();
        let mut job = progress::Job::new(
            host,
            &self.progress,
            owner.0,
            &req.workspace,
            &key,
            named.as_ref().map(|(name, _)| name.as_str()),
            profile,
            previous,
        )?;
        let model = match profile {
            ExplorerProfile::Codex { model, effort } => {
                self.approvals.push_back(Approval {
                    job,
                    id,
                    key,
                    model: model.clone(),
                    effort: effort.clone(),
                    task,
                    named,
                });
                return Some(Admission::AwaitingApproval);
            }
            ExplorerProfile::Antigravity(model) => model.clone(),
        };
        let workspace = req.workspace.clone();
        let name = display_model(&named, format!("Antigravity · {model}"));
        let event = TextEvent::Exploring {
            named: named.is_some(),
            key: key.clone(),
            model: name.clone(),
            task: task.clone(),
        };
        job.bind(&mut self.live, &name, &id);
        self.jobs.spawn(job.run(async move {
            let (_guard, stop) = tokio::sync::oneshot::channel();
            let result = run_agy(
                TextTurn {
                    workspace,
                    model,
                    text: worker_task(named, task),
                    mode: crate::ChatMode::Plan,
                    thread: progress::previous(),
                    context: None,
                    effort: None,
                },
                stop,
            )
            .await;
            finished(key, id, name, result)
        }));
        Some(Admission::Started(event))
    }
}

#[derive(Default)]
struct Output {
    text: String,
}

impl Output {
    fn read(&mut self, msg: &Value, thread: &str, turn: &str) -> Result<bool> {
        let p = &msg["params"];
        if p["threadId"] != thread {
            return Ok(false);
        }
        if msg["method"] == "turn/completed" && p["turn"]["id"] == turn {
            return if p["turn"]["status"] == "completed" {
                Ok(true)
            } else {
                Err(Error::other("Explorer interrupted"))
            };
        }
        let item = &p["item"];
        if p["turnId"] == turn {
            if msg["method"] == "item/started" {
                match item["type"].as_str() {
                    Some("commandExecution") => progress::activity("Command"),
                    Some("mcpToolCall") => progress::activity("MCP tool"),
                    Some("webSearch") => progress::activity("Web search"),
                    _ => {}
                }
            } else if msg["method"] == "item/agentMessage/delta"
                && let Some(s) = p["delta"].as_str()
            {
                progress::delta(s);
            }
        }
        if p["turnId"] == turn
            && matches!(
                msg["method"].as_str(),
                Some("item/started" | "item/completed")
            )
            && matches!(
                item["type"].as_str(),
                Some("subAgentActivity" | "collabAgentToolCall")
            )
        {
            for child in super::history::activity(item, msg["method"] == "item/started", false) {
                progress::nested(child);
            }
        }
        if p["turnId"] == turn
            && msg["method"] == "item/completed"
            && item["type"] == "agentMessage"
            && let Some(text) = item["text"].as_str()
        {
            if self.text.len() + text.len() + 1 > MAX_RESULT {
                return Err(Error::other("Explorer result too large"));
            }
            if !self.text.is_empty() {
                self.text.push('\n');
            }
            self.text.push_str(text);
        }
        Ok(false)
    }
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Connection<R, W> {
    async fn explore(&mut self, child: &StartedChild, task: &str) -> Result<String> {
        if child.sandbox != "readOnly" || child.approval_policy != "never" {
            return Err(Error::other("Unsafe child permissions"));
        }
        let request=self.session.request("turn/start",json!({
            "threadId":child.id,"model":child.model,"effort":child.effort,
            "input":[{"type":"text","text":format!("Investigate this workspace in read-only mode. Return concise findings with paths and line numbers. Do not edit or delegate.\n\n{task}"),"text_elements":[]}]
        }))?;
        let mut early = Vec::new();
        let mut limit = MAX_REPLY;
        let reply = self
            .rpc_with_events(request, |msg| {
                limit = limit
                    .checked_sub(serde_json::to_vec(&msg)?.len() as u64)
                    .ok_or_else(|| Error::other("Excessive explorer events"))?;
                early.push(msg);
                Ok(())
            })
            .await?;
        let turn = reply["turn"]["id"]
            .as_str()
            .filter(|s| !s.is_empty() && reply["turn"]["status"] == "inProgress")
            .ok_or_else(|| Error::other("Invalid explorer turn"))?;
        let mut output = Output::default();
        for msg in early {
            if output.read(&msg, &child.id, turn)? {
                return Ok(output.text);
            }
        }
        let mut inbox = progress::inbox();
        let mut buf = Vec::new();
        let mut pending = None;
        loop {
            let msg = tokio::select! {
            biased;
            Some(text)=async{inbox.as_mut().unwrap().recv().await},if inbox.is_some() && pending.is_none()=>{
            progress::activity("Correction queued");
            let rpc=self.session.request("turn/steer",json!({"threadId":child.id,"expectedTurnId":turn,"input":[{"type":"text","text":text,"text_elements":[]}]}))?;
            pending=rpc["id"].as_u64();
            self.send(&rpc).await?;continue;
            }
            msg=self.read_message(&mut buf)=>msg?,
            };
            if self.reject_request(&msg).await? {
                continue;
            }
            if pending.is_some() && msg["id"].as_u64() == pending && msg.get("method").is_none() {
                if msg.get("error").is_some() || msg["result"]["turnId"] != turn {
                    return Err(Error::other("Worker correction rejected"));
                }
                pending = None;
                progress::activity("Correction accepted");
                continue;
            }
            if output.read(&msg, &child.id, turn)? {
                break;
            }
        }
        Ok(output.text)
    }
}
