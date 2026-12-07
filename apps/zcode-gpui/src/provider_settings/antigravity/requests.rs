//! `antigravity/*` requests against the active workspace's agent and the
//! `antigravity/changed` notification (PROVIDER_SETTINGS.md › Antigravity).

use super::{AntigravityView, Request, SignIn};
use crate::app::store::AppState;
use crate::backend::workspace::Pending;
use gpui::Context;
use serde_json::{Value, json};

const METHOD_NOT_FOUND: i64 = -32601;

impl AppState {
    /// Sends one pane request; false when no started agent could take it.
    fn send_antigravity(&mut self, request: Request, method: &str, params: Value) -> bool {
        let Some((key, _)) = self.provider_settings_target() else {
            self.provider_settings.antigravity.error = Some(no_agent().into());
            return false;
        };
        let Some(ws) = self.ws_mut(&key) else {
            return false;
        };
        let id = ws.next_id();
        ws.pending.insert(
            id,
            Pending::ProviderSettings(crate::provider_settings::Request::Antigravity(request)),
        );
        self.send_request(&key, method, params, id);
        self.ws(&key).is_some_and(|ws| ws.pending.contains_key(&id))
    }

    pub(crate) fn read_antigravity(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let state = &mut self.provider_settings.antigravity;
        if state.loading || state.busy {
            return;
        }
        state.error = None;
        let sent = self.send_antigravity(
            Request::Read,
            "antigravity/read",
            json!({ "refresh": refresh }),
        );
        self.provider_settings.antigravity.loading = sent;
        cx.notify();
    }

    /// Mutations, sign-in and sign-out share one in-flight slot; the pane
    /// disables its controls while `busy`.
    fn send_antigravity_busy(
        &mut self,
        request: Request,
        method: &str,
        params: Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.provider_settings.antigravity.busy {
            return false;
        }
        self.provider_settings.antigravity.error = None;
        let sent = self.send_antigravity(request, method, params);
        self.provider_settings.antigravity.busy = sent;
        cx.notify();
        sent
    }

    pub(crate) fn mutate_antigravity(&mut self, operation: Value, cx: &mut Context<Self>) {
        let params = json!({ "operation": operation });
        self.send_antigravity_busy(Request::Mutate, "antigravity/mutate", params, cx);
    }

    pub(crate) fn start_antigravity_sign_in(&mut self, account: &str, cx: &mut Context<Self>) {
        let request = Request::SignInStart {
            account: account.into(),
        };
        let params = json!({ "accountId": account });
        if self.send_antigravity_busy(request, "antigravity/signIn/start", params, cx) {
            let state = &mut self.provider_settings.antigravity;
            state.confirm = None;
            state.sign_in = Some(SignIn {
                account: account.into(),
                flow: None,
                url: None,
            });
        }
    }

    pub(crate) fn complete_antigravity_sign_in(&mut self, callback: &str, cx: &mut Context<Self>) {
        let Some(flow) = self.antigravity_flow() else {
            return;
        };
        let params = json!({ "flowId": flow, "callbackUrl": callback.trim() });
        self.send_antigravity_busy(
            Request::SignInComplete,
            "antigravity/signIn/complete",
            params,
            cx,
        );
    }

    /// Closes the panel at once; a flow the agent already started is cancelled
    /// there too (a still-pending start is cancelled when it answers).
    pub(crate) fn cancel_antigravity_sign_in(&mut self, cx: &mut Context<Self>) {
        let flow = self.antigravity_flow();
        self.provider_settings.antigravity.sign_in = None;
        if let Some(flow) = flow {
            self.send_antigravity(
                Request::SignInCancel,
                "antigravity/signIn/cancel",
                json!({ "flowId": flow }),
            );
        }
        cx.notify();
    }

    pub(crate) fn sign_out_antigravity(&mut self, account: &str, cx: &mut Context<Self>) {
        let params = json!({ "accountId": account });
        self.send_antigravity_busy(Request::SignOut, "antigravity/signOut", params, cx);
    }

    fn antigravity_flow(&self) -> Option<String> {
        self.provider_settings
            .antigravity
            .sign_in
            .as_ref()
            .and_then(|s| s.flow.clone())
    }

    /// `antigravity/changed` from the agent that made a change.
    pub(crate) fn apply_antigravity_changed(&mut self, params: &Value) {
        if let Some(view) = params.get("view").and_then(AntigravityView::from_value) {
            self.provider_settings.antigravity.apply_view(view);
        }
    }

    pub(crate) fn handle_antigravity_response(
        &mut self,
        request: Request,
        result: &Option<Value>,
        error: &Option<Value>,
        cx: &mut Context<Self>,
    ) {
        let message = error.as_ref().map(|e| {
            e.get("message")
                .and_then(Value::as_str)
                .unwrap_or("rpc error")
                .to_owned()
        });
        let code = error
            .as_ref()
            .and_then(|e| e.get("code"))
            .and_then(Value::as_i64);
        let state = &mut self.provider_settings.antigravity;
        match &request {
            Request::Read => state.loading = false,
            // 取消是“发出即忘”：面板已关闭，不占用 busy，也不覆盖其它请求的错误。
            Request::SignInCancel => {
                if let Some(view) = view_of(result) {
                    state.apply_view(view);
                }
                cx.notify();
                return;
            }
            _ => state.busy = false,
        }
        if let Some(message) = message {
            if request == Request::Read && code == Some(METHOD_NOT_FOUND) {
                state.unavailable = true;
            } else {
                state.error = Some(message);
            }
            if matches!(request, Request::SignInStart { .. }) {
                state.sign_in = None;
            }
            cx.notify();
            return;
        }
        if let Request::SignInStart { account } = request {
            self.settle_antigravity_sign_in_start(&account, result, cx);
            return;
        }
        match view_of(result) {
            Some(view) => {
                state.apply_view(view);
                if request == Request::Mutate {
                    state.editing = None;
                    state.confirm = None;
                }
                if request == Request::SignOut {
                    state.confirm = None;
                }
            }
            None => state.error = Some("invalid Antigravity response".into()),
        }
        cx.notify();
    }

    fn settle_antigravity_sign_in_start(
        &mut self,
        account: &str,
        result: &Option<Value>,
        cx: &mut Context<Self>,
    ) {
        let field = |key: &str| {
            result
                .as_ref()
                .and_then(|r| r.get(key))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let (flow, url) = (field("flowId"), field("authorizationUrl"));
        let state = &mut self.provider_settings.antigravity;
        let waiting = state
            .sign_in
            .as_ref()
            .is_some_and(|s| s.account == account && s.flow.is_none());
        match (waiting, flow, url) {
            (true, Some(flow), Some(url)) => {
                state.sign_in = Some(SignIn {
                    account: account.into(),
                    flow: Some(flow),
                    url: Some(url),
                });
                cx.notify();
            }
            // 用户在 start 应答前点了取消：agy 已在等登录，必须让 agent 收掉这个流程。
            (false, Some(flow), Some(_)) => {
                self.send_antigravity(
                    Request::SignInCancel,
                    "antigravity/signIn/cancel",
                    json!({ "flowId": flow }),
                );
                cx.notify();
            }
            // 无链接 = Key 账号校验通过或 agy 已有登录；结果随 view 到达，主动重读一次。
            _ => {
                if waiting {
                    state.sign_in = None;
                }
                self.read_antigravity(false, cx);
            }
        }
    }
}

fn view_of(result: &Option<Value>) -> Option<AntigravityView> {
    result
        .as_ref()
        .and_then(|r| r.get("view"))
        .and_then(AntigravityView::from_value)
}

fn no_agent() -> &'static str {
    crate::shared::i18n::label(
        "Open a workspace with a running agent to manage Antigravity accounts",
        "请先打开一个已连接智能体的工作区以管理 Antigravity 账号",
    )
}

#[cfg(test)]
#[path = "requests_tests.rs"]
mod tests;
