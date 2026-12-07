//! Antigravity accounts pane state: a cache of the agent's `antigravity/read`
//! view (see PROVIDER_SETTINGS.md › Antigravity accounts). The agent owns
//! accounts.json and the keys; every response or `antigravity/changed`
//! notification replaces `view` wholesale.

use serde_json::Value;

pub(crate) mod requests;

/// Reserved Models-page selection id of the Antigravity row (never a provider id).
pub(crate) const NAV_ID: &str = "gcode:antigravity";

pub(crate) const AUTH_METHODS: [&str; 4] = [
    "oauth-personal",
    "oauth-business",
    "gemini-api-key",
    "agent-platform",
];

/// One in-flight pane request; the response settles it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Request {
    Read,
    Mutate,
    SignInStart { account: String },
    SignInComplete,
    SignInCancel,
    SignOut,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum AccountStatus {
    SignedOut,
    SigningIn,
    SignedIn,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Account {
    pub id: String,
    pub label: String,
    pub auth_method: String,
    pub gcp_project: String,
    pub gcp_location: String,
    pub has_api_key: bool,
    pub status: AccountStatus,
    pub message: Option<String>,
}

impl Account {
    pub(crate) fn google(&self) -> bool {
        uses_google_login(&self.auth_method)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CliInfo {
    /// `ready`, `missing` or `unsupported`.
    pub status: String,
    pub version: Option<String>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AntigravityView {
    pub revision: u64,
    pub cli: CliInfo,
    /// The account every Antigravity session uses; only the user changes it.
    pub active_account: Option<String>,
    pub accounts: Vec<Account>,
}

/// Nav dot of the Antigravity row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum NavStatus {
    Empty,
    Attention,
    Ready,
}

impl AntigravityView {
    pub(crate) fn from_value(value: &Value) -> Option<Self> {
        let cli = value.get("cli")?;
        Some(Self {
            revision: value.get("revision")?.as_u64()?,
            cli: CliInfo {
                status: text(cli, "status")?,
                version: text(cli, "version"),
                message: text(cli, "message"),
            },
            active_account: text(value, "activeAccountId"),
            accounts: value
                .get("accounts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(account)
                .collect(),
        })
    }

    pub(crate) fn account(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    /// The account already holding the shared Google login, except `except`.
    pub(crate) fn google_holder(&self, except: Option<&str>) -> Option<&Account> {
        self.accounts
            .iter()
            .find(|a| a.google() && Some(a.id.as_str()) != except)
    }

    pub(crate) fn nav_status(&self) -> NavStatus {
        if self.accounts.is_empty() {
            NavStatus::Empty
        } else if self.cli.status == "ready"
            && self
                .accounts
                .iter()
                .any(|a| a.status == AccountStatus::SignedIn)
        {
            NavStatus::Ready
        } else {
            NavStatus::Attention
        }
    }

    /// Account ids after moving `id` one step (`up` or down).
    pub(crate) fn moved_order(&self, id: &str, up: bool) -> Option<Vec<String>> {
        let mut ids: Vec<String> = self.accounts.iter().map(|a| a.id.clone()).collect();
        super::moved(&mut ids, id, up).then_some(ids)
    }
}

/// Inline confirmation shown on one account row.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Confirm {
    Remove(String),
    SignOut(String),
}

/// A Google sign-in GPUI started; `flow` is set once `signIn/start` answered.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SignIn {
    pub account: String,
    pub flow: Option<String>,
    pub url: Option<String>,
}

/// Which account the add/edit form edits (`None` = a new account).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Editing {
    pub account: Option<String>,
}

#[derive(Default)]
pub(crate) struct AntigravityState {
    pub view: Option<AntigravityView>,
    pub loading: bool,
    pub busy: bool,
    /// Agent predates `antigravity/*` (-32601).
    pub unavailable: bool,
    pub error: Option<String>,
    pub editing: Option<Editing>,
    pub confirm: Option<Confirm>,
    pub sign_in: Option<SignIn>,
}

impl AntigravityState {
    /// Replaces the cache and drops UI state that points at gone accounts or
    /// a sign-in the agent finished.
    pub(crate) fn apply_view(&mut self, view: AntigravityView) {
        self.unavailable = false;
        let gone = |id: &str| view.account(id).is_none();
        if let Some(Editing { account: Some(id) }) = &self.editing
            && gone(id)
        {
            self.editing = None;
        }
        if let Some(Confirm::Remove(id) | Confirm::SignOut(id)) = &self.confirm
            && gone(id)
        {
            self.confirm = None;
        }
        // 只有 signIn/start 已应答（flow 已知）后，账号离开 signing-in 才代表流程结束；
        // 应答前的旧 view 不能把刚打开的面板关掉。
        if let Some(sign_in) = &self.sign_in
            && sign_in.flow.is_some()
            && view
                .account(&sign_in.account)
                .is_none_or(|a| a.status != AccountStatus::SigningIn)
        {
            self.sign_in = None;
        }
        self.view = Some(view);
    }
}

pub(crate) fn uses_google_login(method: &str) -> bool {
    matches!(method, "oauth-personal" | "oauth-business")
}

pub(crate) fn needs_gcp(method: &str) -> bool {
    matches!(method, "oauth-business" | "agent-platform")
}

pub(crate) fn needs_key(method: &str) -> bool {
    matches!(method, "gemini-api-key" | "agent-platform")
}

/// A pasted loopback callback the agent will accept (mirrors the protocol schema).
pub(crate) fn valid_callback(url: &str) -> bool {
    ["http://127.0.0.1:", "http://localhost:"]
        .iter()
        .any(|prefix| {
            url.strip_prefix(prefix).is_some_and(|rest| {
                let port: String = rest.chars().take_while(char::is_ascii_digit).collect();
                !port.is_empty() && rest[port.len()..].starts_with('/')
            })
        })
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn account(value: &Value) -> Option<Account> {
    let status = match value.get("status")?.as_str()? {
        "signed-in" => AccountStatus::SignedIn,
        "signing-in" => AccountStatus::SigningIn,
        "error" => AccountStatus::Error,
        _ => AccountStatus::SignedOut,
    };
    Some(Account {
        id: text(value, "accountId")?,
        label: text(value, "label")?,
        auth_method: text(value, "authMethod")?,
        gcp_project: text(value, "gcpProject").unwrap_or_default(),
        gcp_location: text(value, "gcpLocation").unwrap_or_default(),
        has_api_key: value.get("hasApiKey").and_then(Value::as_bool) == Some(true),
        status,
        message: text(value, "message"),
    })
}

#[cfg(test)]
#[path = "antigravity_tests.rs"]
pub(crate) mod tests;
