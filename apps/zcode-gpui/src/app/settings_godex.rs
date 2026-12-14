//! Each desktop account operation owns a private server and a unique request ID.
use super::native_models::Selection;
use super::root::RootView;
use super::settings_rows::{ControlWidth, settings_card, settings_row};
use crate::shared::i18n::label;
use crate::shared::theme::{active_theme, ui_size};
use ely_gpui_component::buttons::{Button, ButtonVariant};
use ely_gpui_component::theme::ControlSize;
use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
};
use godex_codex_bridge::{Account, RateLimits, Server};
use gpui::{AnyElement, Context, div, prelude::*, px};
use std::{env, io, path::PathBuf};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Check,
    Login,
    Logout,
}

pub(super) enum Summary {
    SignedOut,
    SignedIn {
        plan: String,
        models: Option<Selection>,
        limits: Option<RateLimits>,
    },
}

enum Event {
    Browser(String),
    Done(Option<Summary>),
}

#[derive(Default)]
pub(super) enum Preview {
    #[default]
    Idle,
    Pending {
        id: Uuid,
        action: Action,
        previous: Option<(String, Option<String>)>,
        _cancel: oneshot::Sender<()>,
    },
    Ready(Summary),
    Failed,
}

impl Preview {
    pub(super) fn selected(&self) -> Option<(&str, Option<&str>)> {
        match self {
            Self::Ready(Summary::SignedIn { models, .. }) => models.as_ref()?.selected(),
            _ => None,
        }
    }

    pub(super) fn close_settings(&mut self, native: bool) {
        if let Self::Pending { action, .. } = self
            && (!native || *action == Action::Login)
        {
            *self = Self::Idle;
        }
    }

    pub(super) fn limits(&self) -> Option<&RateLimits> {
        match self {
            Self::Ready(Summary::SignedIn { limits, .. }) => limits.as_ref(),
            _ => None,
        }
    }

    fn usage_rows(&self) -> Vec<String> {
        if !matches!(self, Self::Ready(Summary::SignedIn { .. })) {
            return vec![];
        }
        let mut rows = self
            .limits()
            .map(super::godex_usage::rows)
            .unwrap_or_default();
        if rows.is_empty() {
            rows.push(label("Codex usage unavailable", "无法获取 Codex 用量").to_owned());
        }
        rows
    }

    fn begin(&mut self, action: Action) -> Option<(Uuid, oneshot::Receiver<()>)> {
        match (&*self, action) {
            (Self::Pending { .. }, _) => return None,
            (_, Action::Check)
            | (Self::Ready(Summary::SignedOut), Action::Login)
            | (Self::Ready(Summary::SignedIn { .. }), Action::Logout) => {}
            _ => return None,
        }
        let id = Uuid::now_v7();
        let (cancel, rx) = oneshot::channel();
        let previous = self
            .selected()
            .filter(|_| action == Action::Check)
            .map(|(model, effort)| (model.to_owned(), effort.map(str::to_owned)));
        *self = Self::Pending {
            id,
            action,
            previous,
            _cancel: cancel,
        };
        Some((id, rx))
    }

    fn apply(&mut self, request: Uuid, event: Event, open: impl FnOnce(&str)) -> Option<bool> {
        let Self::Pending {
            id,
            action,
            previous,
            ..
        } = self
        else {
            return None;
        };
        if *id != request {
            return None;
        }
        match event {
            Event::Browser(url) if *action == Action::Login => open(&url),
            Event::Browser(_) => {}
            Event::Done(mut result) => {
                if let Some(Summary::SignedIn {
                    models: Some(models),
                    ..
                }) = &mut result
                    && let Some((id, effort)) = previous
                {
                    models.restore(id, effort.as_deref());
                }
                let signed_in = result
                    .as_ref()
                    .map(|s| matches!(s, Summary::SignedIn { .. }));
                *self = result.map_or(Self::Failed, Self::Ready);
                return signed_in;
            }
        }
        None
    }

    pub(super) fn status(&self) -> String {
        match self {
            Self::Idle => label(
                "Check your separate ChatGPT sign-in.",
                "检查独立的 ChatGPT 登录状态。",
            ),
            Self::Pending { action, .. } => match action {
                Action::Check => label("Checking account…", "正在检查账号…"),
                Action::Login => label(
                    "Complete sign-in in your browser.",
                    "请在浏览器中完成登录。",
                ),
                Action::Logout => label("Signing out of Godex…", "正在退出 Godex…"),
            },
            Self::Ready(Summary::SignedOut) => label("Signed out.", "未登录。"),
            Self::Ready(Summary::SignedIn { plan, models, .. }) => {
                let count = models.as_ref().map(Selection::count).map_or_else(
                    || label("Model list unavailable", "无法获取模型列表").to_owned(),
                    |n| label(&format!("{n} models"), &format!("{n} 个模型")).to_owned(),
                );
                return format!("{} · {plan} · {count}", label("Signed in", "已登录"));
            }
            Self::Failed => label(
                "Couldn’t confirm account status. Check the Godex server bundle and try again.",
                "无法确认账号状态。请检查 Godex 服务程序后重试。",
            ),
        }
        .to_owned()
    }
}

pub(crate) fn data_dir() -> io::Result<PathBuf> {
    let (base, folder) = if cfg!(windows) {
        ("LOCALAPPDATA", "Godex")
    } else {
        ("HOME", ".godex")
    };
    // 验收窗口与正常窗口可能共用进程环境。临时配置必须使用自己的登录目录。
    let data = match crate::shared::isolation::active() {
        Some(profile) => profile.data_base().join("Godex"),
        None => PathBuf::from(
            env::var_os(base).ok_or_else(|| io::Error::other("Missing data directory"))?,
        )
        .join(folder),
    };
    Ok(data)
}

async fn run(action: Action, tx: &mpsc::UnboundedSender<Event>) -> io::Result<Summary> {
    let exe = env::current_exe()?;
    let bundle = exe
        .parent()
        .ok_or_else(|| io::Error::other("Missing executable directory"))?
        .join("codex");
    let data = data_dir()?;
    let mut server = Server::start(&bundle, &data).await?;
    match action {
        Action::Check => {}
        Action::Login => {
            server
                .login(|url| {
                    tx.unbounded_send(Event::Browser(url))
                        .map_err(|_| io::Error::other("Preview closed"))
                })
                .await?
        }
        Action::Logout => server.logout().await?,
    }
    let summary = match server.account().await? {
        Account::SignedOut => Summary::SignedOut,
        Account::ChatGpt { plan } => Summary::SignedIn {
            plan,
            models: server.catalog().await.ok().map(Selection::new),
            limits: server.rate_limits().await.ok(),
        },
    };
    server.shutdown().await?;
    Ok(summary)
}

impl RootView {
    pub(crate) fn check_native_account(&mut self, cx: &mut Context<Self>) {
        if self.state.read(cx).native.enabled {
            self.start_preview(Action::Check, cx);
        }
    }

    pub(super) fn start_preview(&mut self, action: Action, cx: &mut Context<Self>) {
        if !self.desktop_tools(cx) || (!self.settings.open && action != Action::Check) {
            return;
        }
        let pending = self.state.update(cx, |s, cx| {
            let pending = s.native.account.begin(action)?;
            cx.notify();
            Some(pending)
        });
        let Some((id, cancelled)) = pending else {
            return;
        };
        let (tx, mut rx) = mpsc::unbounded();
        // A closed channel also covers thread spawn, runtime startup and worker failures.
        let _ = std::thread::Builder::new()
            .name("godex-account".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = cancelled => {}
                        result = run(action, &tx) => {
                            let _ = tx.unbounded_send(Event::Done(result.ok()));
                        }
                    }
                });
            });
        cx.spawn(async move |this, cx| {
            loop {
                let event = rx.next().await.unwrap_or(Event::Done(None));
                let done = matches!(event, Event::Done(_));
                let alive = this.update(cx, |this, cx| {
                    this.state.update(cx, |s, cx| {
                        let confirmed = s.native.account.apply(id, event, |url| cx.open_url(url));
                        if s.native.enabled
                            && let Some(signed_in) = confirmed
                        {
                            s.native_account_changed(signed_in, cx);
                        }
                        cx.notify();
                    });
                    cx.notify();
                });
                if done || alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn godex_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let native = &self.state.read(cx).native;
        let preview = &native.account;
        let pending_id = match preview {
            Preview::Pending { id, .. } => Some(*id),
            _ => None,
        };
        let (id, text, action) = match preview {
            Preview::Idle | Preview::Failed => (
                "godex-check",
                label("Check account", "检查账号"),
                Some(Action::Check),
            ),
            Preview::Ready(Summary::SignedOut) => {
                ("godex-login", label("Sign in", "登录"), Some(Action::Login))
            }
            Preview::Ready(Summary::SignedIn { .. }) => (
                "godex-logout",
                label("Sign out", "退出登录"),
                Some(Action::Logout),
            ),
            Preview::Pending { .. } => ("godex-cancel", label("Cancel", "取消"), None),
        };
        let control = div()
            .flex()
            .gap_1()
            .when(matches!(preview, Preview::Ready(_)), |el| {
                el.child(
                    Button::new("godex-refresh", label("Refresh", "刷新"))
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .on_click(
                            cx.listener(|this, _, _, cx| this.start_preview(Action::Check, cx)),
                        ),
                )
            })
            .child(
                Button::new(id, text)
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Outline)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(action) = action {
                            this.start_preview(action, cx);
                        } else if let Some(request) = pending_id {
                            this.state.update(cx, |s, cx| {
                                if matches!(s.native.account, Preview::Pending { id, .. } if id == request) {
                                    s.native.account = Preview::Idle;
                                    cx.notify();
                                }
                            });
                            cx.notify();
                        }
                    })),
            );
        #[cfg(test)]
        let control = crate::app::test_support::track_children(
            control,
            if matches!(preview, Preview::Ready(_)) {
                vec!["godex-refresh".into(), id.to_owned()]
            } else {
                vec![id.to_owned()]
            },
        );
        let note = if native.enabled {
            label(
                "Choose how Codex asks for approval in the composer. Plan stays read-only.",
                "在输入框选择 Codex 的审批方式。规划模式始终为只读。",
            )
        } else {
            label(
                "Chats still use the legacy GCode backend.",
                "聊天仍使用原有的 GCode 后端。",
            )
        };
        let account = settings_row(
            label("ChatGPT account", "ChatGPT 账号"),
            Some(format!("{}  {note}", native.status()).into()),
            control,
            ControlWidth::Default,
        );
        let usage = preview.usage_rows().into_iter().map(|row| {
            div()
                .px_4()
                .py_2()
                .text_size(px(ui_size(14.)))
                .text_color(active_theme().foreground)
                .child(row)
                .into_any_element()
        });
        settings_card(std::iter::once(account).chain(usage)).into_any_element()
    }
}

#[cfg(test)]
#[path = "settings_godex_tests.rs"]
mod tests;
