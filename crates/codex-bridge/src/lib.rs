//! UI-independent app-server protocol. No upstream Rust dependencies.
use serde_json::{Value, json};
use std::io::{Error, Result};
use std::path::PathBuf;

pub mod agy;
mod plan;
mod rate_limits;
pub use plan::{PlanStep, PlanUpdate, StepStatus};
mod roles;
mod server;
pub use rate_limits::{RateLimitWindow, RateLimits};
pub use roles::{Catalog, CatalogModel, Child, Delegation, Role, StartedChild};
pub use server::Server;
pub use server::desktop::{DesktopCall, DesktopTools, SearchIndex};
pub use server::explorer::{ExplorerProfile, NamedProfile};
pub use server::history::{ThreadSummary, TurnText};
pub use server::questions::McpPrompt;
pub use server::questions::{AsyncQuestion, PlanQuestion};
pub use server::turn::{ChatMode, Followup, TextEvent, TextTurn};

#[derive(PartialEq, Eq, Debug)]
pub enum Account {
    SignedOut,
    ChatGpt { plan: String },
}

impl Account {
    pub fn parse(result: &Value) -> Result<Self> {
        match result.get("account") {
            Some(Value::Null) => Ok(Self::SignedOut),
            Some(account) if account["type"] == "chatgpt" => Ok(Self::ChatGpt {
                plan: account["planType"]
                    .as_str()
                    .ok_or_else(|| Error::other("Missing plan type"))?
                    .into(),
            }),
            _ => Err(Error::other(
                "Expected a ChatGPT account or signed-out state",
            )),
        }
    }
}

#[derive(PartialEq)]
enum Phase {
    New,
    Initializing,
    Ready,
}

pub struct Session {
    home: PathBuf,
    phase: Phase,
    next_id: u64,
}

impl Session {
    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            phase: Phase::New,
            next_id: 1,
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        if self.phase != Phase::Ready && method != "initialize" {
            return Err(Error::other("Server not initialized"));
        }
        let id = self.next_id;
        self.next_id = id
            .checked_add(1)
            .ok_or_else(|| Error::other("Request ID exhausted"))?;
        let mut request = json!({"id":id, "method":method});
        if !params.is_null() {
            request["params"] = params;
        }
        Ok(request)
    }

    pub fn initialize(&mut self) -> Result<Value> {
        if self.phase != Phase::New {
            return Err(Error::other("Already initialized"));
        }
        self.phase = Phase::Initializing;
        self.request(
            "initialize",
            json!({
                "clientInfo":{"name":"godex","title":"Godex","version":env!("CARGO_PKG_VERSION")},
                "capabilities":{"experimentalApi":true,"explicitGatewayOauth":true}
            }),
        )
    }

    pub fn accept_initialization(&mut self, reply: &Value) -> Result<Value> {
        let reported = reply["codexHome"].as_str().map(PathBuf::from);
        if self.phase != Phase::Initializing || reported.as_ref() != Some(&self.home) {
            return Err(Error::other(
                "Unexpected Codex home or initialization sequence",
            ));
        }
        self.phase = Phase::Ready;
        Ok(json!({"method":"initialized"}))
    }

    pub fn account(&mut self) -> Result<Value> {
        self.request("account/read", json!({"refreshToken":false}))
    }

    pub fn rate_limits(&mut self) -> Result<Value> {
        self.request(
            "account/rateLimits/read",
            json!({"excludeResetCreditDetails":true}),
        )
    }

    pub fn login(&mut self) -> Result<Value> {
        self.request("account/login/start", json!({"type":"chatgpt"}))
    }

    pub fn cancel_login(&mut self, login_id: &str) -> Result<Value> {
        self.request("account/login/cancel", json!({"loginId":login_id}))
    }

    pub fn logout(&mut self) -> Result<Value> {
        self.request("account/logout", Value::Null)
    }

    pub fn models(&mut self, cursor: Option<&str>) -> Result<Value> {
        self.request("model/list", json!({"cursor":cursor,"includeHidden":false}))
    }
}
