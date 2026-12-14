//! One thread's private TypeScript session over the pinned Codex V8 host's stdio.
//! The caller supplies only the tools allowed in this thread. It must check
//! approvals and redact the result before returning it to the cell.
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::{
    io::{Error, Result},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{
    process::{Child, Command},
    time::timeout,
};
use tonic::{
    Streaming,
    transport::{Channel, Endpoint},
};

mod wire {
    tonic::include_proto!("codex.code_mode.v1");
}
use wire::{code_mode_host_client::CodeModeHostClient, session_event::Event};
type Client = CodeModeHostClient<Channel>;
const LIMIT: Duration = Duration::from_secs(60);

struct Session {
    _child: Child,
    client: Client,
    id: String,
    events: Streaming<wire::SessionEvent>,
    calls: Streaming<wire::ToolCall>,
    sequence: u64,
}

pub struct Cells(Option<Session>);

impl Cells {
    pub async fn open(bundle: &Path) -> Result<Self> {
        if !bundle.is_absolute() {
            return Err(Error::other("Expected an absolute bundle directory"));
        }
        timeout(Duration::from_secs(15), Session::connect(bundle))
            .await
            .map_err(|_| Error::other("Code Mode startup timed out"))?
            .map(|session| Self(Some(session)))
    }

    /// Dropping an in-flight call also drops the process, so the next
    /// execution cannot receive callbacks left over from an abandoned cell.
    pub async fn run<F, Fut>(
        &mut self,
        source: &str,
        tools: &[&str],
        broker: F,
    ) -> Result<Vec<String>>
    where
        F: FnMut(String, Value) -> Fut,
        Fut: Future<Output = Option<Value>>,
    {
        let js = godex_typescript::transpile(source)?;
        let mut session = self
            .0
            .take()
            .ok_or_else(|| Error::other("Code Mode session closed"))?;
        let outcome = timeout(LIMIT, session.execute(js, tools, broker))
            .await
            .map_err(|_| Error::other("Code Mode cell timed out"))??;
        self.0 = Some(session);
        match outcome.outcome {
            Some(wire::execution_outcome::Outcome::Completed(done))
                if done.error_text.is_none() => {}
            _ => return Err(Error::other("Code Mode cell failed")),
        }
        outcome
            .content_items
            .into_iter()
            .map(|item| match item.item {
                Some(wire::content_item::Item::Text(value)) => Ok(value.text),
                _ => Err(Error::other("Cell returned non-text output")),
            })
            .collect()
    }
}

impl Session {
    async fn connect(bundle: &Path) -> Result<Self> {
        let mut command = Command::new(bundle.join(format!(
            "codex-code-mode-host{}",
            std::env::consts::EXE_SUFFIX
        )));
        command.env_clear();
        for key in ["SystemRoot", "WINDIR", "TEMP", "TMP", "TMPDIR"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        let mut child = command
            .args(["--listen", "grpc+stdio://"])
            .current_dir(bundle)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut io = Some(TokioIo::new(tokio::io::join(
            child
                .stdout
                .take()
                .ok_or_else(|| Error::other("Missing host stdout"))?,
            child
                .stdin
                .take()
                .ok_or_else(|| Error::other("Missing host stdin"))?,
        )));
        // HTTP/2 needs a URI authority. The connector only accepts the private pipes once.
        let channel = Endpoint::from_static("http://godex.invalid")
            .connect_with_connector(tower::service_fn(move |_| {
                std::future::ready(io.take().ok_or_else(|| Error::other("Host disconnected")))
            }))
            .await
            .map_err(Error::other)?;
        let mut client = Client::new(channel);
        let mut events = client
            .open_session(wire::OpenSessionRequest {
                cell_execution_limits: Some(wire::SessionCellExecutionLimits {
                    max_heap_size_bytes: Some(128 * 1024 * 1024),
                    max_yield_time_ms: Some(10000),
                }),
                output_truncation: Some(wire::OutputTruncation::Server as i32),
                max_pending_delegate_calls: Some(32),
                ..Default::default()
            })
            .await
            .map_err(Error::other)?
            .into_inner();
        let Some(Event::Opened(opened)) = events
            .message()
            .await
            .map_err(Error::other)?
            .and_then(|event| event.event)
        else {
            return Err(Error::other("Missing Code Mode session"));
        };
        if opened.output_truncation != Some(wire::OutputTruncation::Server as i32) {
            return Err(Error::other("Code Mode host lacks output limits"));
        }
        let id = opened.session_id;
        let calls = client
            .subscribe_to_tool_calls(wire::SubscribeToToolCallsRequest {
                session_id: id.clone(),
                ..Default::default()
            })
            .await
            .map_err(Error::other)?
            .into_inner();
        Ok(Self {
            _child: child,
            client,
            id,
            events,
            calls,
            sequence: 0,
        })
    }

    async fn execute<F, Fut>(
        &mut self,
        source: String,
        tools: &[&str],
        mut broker: F,
    ) -> Result<wire::ExecutionOutcome>
    where
        F: FnMut(String, Value) -> Fut,
        Fut: Future<Output = Option<Value>>,
    {
        self.sequence += 1;
        let execution = self.sequence.to_string();
        let request = wire::ExecuteRequest {
            session_id: self.id.clone(),
            execution_id: execution.clone(),
            tool_call_id: execution.clone(),
            source,
            enabled_tools: tools
                .iter()
                .map(|name| wire::ToolDefinition {
                    name: name.to_string(),
                    tool_name: Some(wire::ToolName {
                        name: name.to_string(),
                        namespace: None,
                    }),
                    kind: wire::ToolKind::Function as i32,
                    ..Default::default()
                })
                .collect(),
            yield_time_ms: Some(10000),
            max_output_tokens: Some(8192),
            catalog_revision: None,
        };
        let observed = observe(self.client.clone(), request);
        tokio::pin!(observed);
        let mut next = 1;
        let mut closed = false;
        loop {
            tokio::select! {
                biased;
                outcome = &mut observed => return outcome,
                event = self.events.message() => {
                    closed |= self.handle_event(event.map_err(Error::other)?, &execution).await?;
                }
                call = self.calls.message() => {
                    let call = call.map_err(Error::other)?
                        .ok_or_else(|| Error::other("Tool stream closed"))?;
                    let tool = call.tool_name.ok_or_else(|| Error::other("Missing tool name"))?;
                    if closed || call.session_id != self.id || call.execution_id != execution
                        || call.sequence != next || tool.namespace.is_some()
                        || call.tool_kind != wire::ToolKind::Function as i32
                        || !tools.contains(&tool.name.as_str())
                    {
                        return Err(Error::other("Unexpected Code Mode tool request"));
                    }
                    next += 1;
                    let args = serde_json::from_slice(call.input_json.as_deref().unwrap_or(b"{}"))?;
                    let approval = broker(tool.name, args);
                    tokio::pin!(approval);
                    let result = loop {
                        tokio::select! {
                            biased;
                            outcome = &mut observed => return outcome,
                            event = self.events.message() => {
                                if self.handle_event(event.map_err(Error::other)?, &execution).await? {
                                    return Err(Error::other("Cell closed during approval"));
                                }
                            }
                            result = &mut approval => break result,
                        }
                    };
                    self.reply(call.invocation_id, result).await?;
                }
            }
        }
    }

    async fn handle_event(
        &mut self,
        event: Option<wire::SessionEvent>,
        execution: &str,
    ) -> Result<bool> {
        match event.and_then(|event| event.event) {
            Some(Event::CellClosed(cell)) => Ok(cell.execution_id == execution),
            Some(Event::Heartbeat(_)) => Ok(false),
            Some(Event::Notification(note)) => {
                self.client
                    .acknowledge_notification(wire::AcknowledgeNotificationRequest {
                        session_id: self.id.clone(),
                        notification_id: note.notification_id,
                    })
                    .await
                    .map_err(Error::other)?;
                Ok(false)
            }
            // A cancellation can arrive before the corresponding invocation.
            // Retire this session rather than executing an obsolete request.
            _ => Err(Error::other("Code Mode session interrupted")),
        }
    }

    async fn reply(&mut self, invocation_id: String, result: Option<Value>) -> Result<()> {
        use wire::complete_tool_call_request::Outcome;
        let outcome = match result {
            Some(value) => Outcome::Succeeded(wire::ToolCallSucceeded {
                output_json: serde_json::to_vec(&value)?,
                result_format: 0,
            }),
            None => Outcome::Failed(wire::ToolCallFailed {
                message: "Tool request denied".into(),
            }),
        };
        self.client
            .complete_tool_call(wire::CompleteToolCallRequest {
                session_id: self.id.clone(),
                invocation_id,
                outcome: Some(outcome),
            })
            .await
            .map_err(Error::other)?;
        Ok(())
    }
}

async fn observe(
    mut client: Client,
    request: wire::ExecuteRequest,
) -> Result<wire::ExecutionOutcome> {
    use wire::{execute_event::Event, execution_outcome::Outcome, wait_response::State};
    let id = request.session_id.clone();
    let execution = request.execution_id.clone();
    let mut stream = client
        .execute(request)
        .await
        .map_err(Error::other)?
        .into_inner();
    let Some(Event::Started(started)) = stream
        .message()
        .await
        .map_err(Error::other)?
        .and_then(|e| e.event)
    else {
        return Err(Error::other("Missing cell start"));
    };
    let Some(Event::Outcome(mut outcome)) = stream
        .message()
        .await
        .map_err(Error::other)?
        .and_then(|e| e.event)
    else {
        return Err(Error::other("Missing cell outcome"));
    };
    let mut index = 0;
    let mut output = Vec::new();
    loop {
        if started.execution_id != execution || started.cell_id != outcome.cell_id {
            return Err(Error::other("Mismatched cell response"));
        }
        output.append(&mut outcome.content_items);
        if !matches!(outcome.outcome, Some(Outcome::Yielded(_))) {
            outcome.content_items = output;
            return Ok(outcome);
        }
        index += 1;
        if index > 32 {
            return Err(Error::other("Too many Code Mode yields"));
        }
        let wait = client
            .wait(wire::WaitRequest {
                session_id: id.clone(),
                cell_id: started.cell_id.clone(),
                wait_id: format!("{execution}-{index}"),
                yield_time_ms: 10000,
                max_output_tokens: Some(8192),
            })
            .await
            .map_err(Error::other)?
            .into_inner();
        let Some(State::LiveCell(live)) = wait.state else {
            return Err(Error::other("Cell disappeared"));
        };
        outcome = live;
    }
}
