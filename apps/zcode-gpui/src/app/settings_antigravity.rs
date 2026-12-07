//! Settings › Models › Agents › Antigravity: the account list with sign-in,
//! sign-out and remove (PROVIDER_SETTINGS.md › Antigravity accounts).

use crate::app::root::RootView;
use crate::app::settings_antigravity_form::{method_label, note, target};
use crate::provider_settings::antigravity::{
    Account, AccountStatus, AntigravityView, Confirm, Editing, NAV_ID, NavStatus,
};
use crate::shared::i18n::label;
use crate::shared::theme::{active_theme, font_size_sm, ui_size};
use ely_gpui_component::buttons::{Button, ButtonVariant, IconButton};
use ely_gpui_component::primitives::IconName;
use ely_gpui_component::theme::ControlSize;
use gpui::{AnyElement, Context, IntoElement, Rgba, Window, div, prelude::*, px};
use serde_json::json;

fn status_color(status: &AccountStatus) -> Rgba {
    let theme = active_theme();
    match status {
        AccountStatus::SignedIn => theme.success,
        AccountStatus::SigningIn => theme.warning,
        AccountStatus::Error => theme.destructive,
        AccountStatus::SignedOut => theme.subtlest,
    }
}

fn status_text(status: &AccountStatus) -> &'static str {
    match status {
        AccountStatus::SignedIn => label("Signed in", "已登录"),
        AccountStatus::SigningIn => label("Signing in…", "正在登录…"),
        AccountStatus::Error => label("Error", "出错"),
        AccountStatus::SignedOut => label("Signed out", "未登录"),
    }
}

fn dot(color: Rgba) -> impl IntoElement {
    div().flex_none().size(px(8.)).rounded_full().bg(color)
}

/// What the inline confirmation says before the action runs.
pub(crate) fn confirm_text(confirm: &Confirm, account: &Account) -> &'static str {
    match (confirm, account.google()) {
        (Confirm::SignOut(_), true) => label(
            "This signs agy out on this computer, including the agy you use in a terminal.",
            "这会让本机的 agy 退出登录，包括你在终端里使用的 agy。",
        ),
        (Confirm::SignOut(_), false) => label(
            "The stored API key will be deleted.",
            "已保存的 API 密钥将被删除。",
        ),
        (Confirm::Remove(_), true) => label(
            "Remove this account from GCode? The agy Google login itself stays.",
            "从 GCode 中移除此账号？agy 自身的 Google 登录会保留。",
        ),
        (Confirm::Remove(_), false) => label(
            "Remove this account and its stored key?",
            "移除此账号及其已保存的密钥？",
        ),
    }
}

impl RootView {
    /// The "Agents" group of the Models nav.
    pub(crate) fn antigravity_nav(&mut self, active: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = active_theme();
        let dot_color = match self
            .state
            .read(cx)
            .provider_settings
            .antigravity
            .view
            .as_ref()
            .map(AntigravityView::nav_status)
        {
            Some(NavStatus::Ready) => theme.success,
            Some(NavStatus::Attention) => theme.warning,
            _ => theme.subtlest,
        };
        let row = div()
            .id("provider-nav-antigravity")
            .h(px(32.))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded_lg()
            .cursor_pointer()
            .text_size(px(ui_size(14.)))
            .text_color(theme.foreground)
            .when(active, |el| el.bg(theme.surface_hover))
            .when(!active, |el| el.hover(|s| s.bg(theme.surface_hover)))
            .child(dot(dot_color))
            .child(div().flex_1().min_w_0().truncate().child("Antigravity"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.update(cx, |s, cx| {
                    let page = &mut s.provider_settings;
                    page.selected = Some(NAV_ID.into());
                    page.adding = false;
                    page.confirm_delete = None;
                    // 每个工作区智能体各自持有服务；进入时重读，拿到其它智能体写入的变化。
                    s.read_antigravity(false, cx);
                })
            }));
        div()
            .child(
                div()
                    .px_2()
                    .pt_2()
                    .pb_1()
                    .text_size(px(font_size_sm()))
                    .text_color(theme.subtle)
                    .child(label("Agents", "智能体")),
            )
            .child(target("provider-nav-antigravity", row))
            .into_any_element()
    }

    pub(crate) fn render_antigravity_pane(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = active_theme();
        let state = &self.state.read(cx).provider_settings.antigravity;
        let (view, loading, busy, unavailable) = (
            state.view.clone(),
            state.loading,
            state.busy,
            state.unavailable,
        );
        let (error, editing, confirm, sign_in) = (
            state.error.clone(),
            state.editing.clone(),
            state.confirm.clone(),
            state.sign_in.clone(),
        );
        let refresh = IconButton::new("antigravity-refresh", IconName::RefreshCw)
            .tooltip(label("Refresh", "刷新"))
            .disabled(loading || busy || unavailable)
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.update(cx, |s, cx| s.read_antigravity(true, cx))
            }));
        let add = Button::new("antigravity-add", label("Add account", "添加账号"))
            .icon(IconName::Plus)
            .size(ControlSize::Sm)
            .disabled(view.is_none() || busy || editing.is_some())
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.update(cx, |s, cx| {
                    let page = &mut s.provider_settings.antigravity;
                    page.editing = Some(Editing { account: None });
                    page.confirm = None;
                    cx.notify();
                })
            }));
        let header = div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(ui_size(16.)))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("Antigravity"),
                    )
                    .child(note(
                        label(
                            "Google Antigravity CLI (agy) accounts. GCode runs agy as an agent for these accounts.",
                            "Google Antigravity CLI（agy）账号。GCode 以智能体方式运行 agy。",
                        ),
                        theme.subtle,
                    )),
            )
            .child(target("antigravity-refresh", refresh))
            .child(target("antigravity-add", add));
        let mut pane = div().flex().flex_col().gap_4().child(header);
        if let Some(error) = error {
            pane = pane.child(note(&error, theme.destructive));
        }
        let Some(view) = view else {
            let text = if unavailable {
                label(
                    "This agent backend does not support Antigravity accounts. Run GPUI with its own backend.",
                    "当前智能体后端不支持 Antigravity 账号。请使用 GPUI 自带的后端。",
                )
            } else {
                label("Loading accounts…", "正在加载账号…")
            };
            return pane.child(note(text, theme.subtle)).into_any_element();
        };
        let cli = match (view.cli.status.as_str(), &view.cli.version) {
            ("ready", Some(version)) => (format!("agy {version}"), theme.subtle),
            ("ready", None) => ("agy".to_owned(), theme.subtle),
            ("missing", _) => (
                label(
                    "agy is not installed. Install the Antigravity CLI to sign in.",
                    "未安装 agy。请先安装 Antigravity CLI。",
                )
                .to_owned(),
                theme.warning,
            ),
            _ => (
                view.cli.message.clone().unwrap_or_else(|| {
                    label("This agy version is not supported.", "不支持此 agy 版本。").into()
                }),
                theme.warning,
            ),
        };
        // 合规（Antigravity 条款）：GCode 不按额度自动换号，也不碰 agy 的登录凭据；
        // 只有用户点「使用」才换账号，换 Google 账号走 agy 自己的退出 / 登录。
        pane = pane.child(note(&cli.0, cli.1)).child(note(
            label(
                "GCode uses one account at a time and never switches on its own. To use another Google account, sign out and sign in again through agy.",
                "GCode 一次只使用一个账号，不会自动切换。要换 Google 账号，请通过 agy 退出后重新登录。",
            ),
            theme.subtle,
        ));
        if let Some(editing) = editing.as_ref().filter(|e| e.account.is_none()) {
            self.sync_antigravity_form(Some(editing), &view, window, cx);
            pane = pane.child(self.render_antigravity_form(&view, editing, busy, cx));
        } else {
            self.sync_antigravity_form(editing.as_ref(), &view, window, cx);
        }
        if view.accounts.is_empty() {
            return pane
                .child(note(
                    label("No accounts yet.", "还没有账号。"),
                    theme.subtle,
                ))
                .into_any_element();
        }
        let mut list = div().flex().flex_col().gap_2();
        for account in &view.accounts {
            list = list.child(self.antigravity_account_row(
                &view,
                account,
                busy,
                confirm.as_ref(),
                cx,
            ));
            if editing.as_ref().and_then(|e| e.account.as_deref()) == Some(account.id.as_str()) {
                list = list.child(self.render_antigravity_form(
                    &view,
                    editing.as_ref().unwrap(),
                    busy,
                    cx,
                ));
            }
            if let Some(sign_in) = sign_in.as_ref().filter(|s| s.account == account.id) {
                list = list.child(self.render_antigravity_sign_in(sign_in, busy, cx));
            }
        }
        pane.child(list).into_any_element()
    }

    fn antigravity_account_row(
        &mut self,
        view: &AntigravityView,
        account: &Account,
        busy: bool,
        confirm: Option<&Confirm>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = active_theme();
        let confirming = confirm.filter(
            |c| matches!(c, Confirm::Remove(id) | Confirm::SignOut(id) if *id == account.id),
        );
        let mut detail = format!(
            "{} · {}",
            method_label(&account.auth_method),
            status_text(&account.status)
        );
        if view.active_account.as_deref() == Some(account.id.as_str()) {
            detail = format!("{detail} · {}", label("In use", "使用中"));
        }
        let mut info = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .text_size(px(ui_size(14.)))
                    .text_color(theme.foreground)
                    .truncate()
                    .child(account.label.clone()),
            )
            .child(note(&detail, theme.subtle));
        if let Some(message) = &account.message {
            let color = if account.status == AccountStatus::Error {
                theme.destructive
            } else {
                theme.warning
            };
            info = info.child(note(message, color));
        }
        if let Some(confirm) = confirming {
            info = info.child(note(confirm_text(confirm, account), theme.foreground));
        }
        let actions = match confirming {
            Some(confirm) => self.antigravity_confirm_actions(confirm.clone(), busy, cx),
            None => self.antigravity_row_actions(view, account, busy, cx),
        };
        div()
            .flex()
            .items_center()
            .gap_3()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .child(dot(status_color(&account.status)))
            .child(info)
            .child(actions)
            .into_any_element()
    }

    fn antigravity_confirm_actions(
        &mut self,
        confirm: Confirm,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = match &confirm {
            Confirm::SignOut(_) => label("Sign out", "退出登录"),
            Confirm::Remove(_) => label("Remove", "移除"),
        };
        div()
            .flex()
            .gap_2()
            .child(target(
                "antigravity-confirm",
                Button::new("antigravity-confirm", text)
                    .variant(ButtonVariant::Danger)
                    .size(ControlSize::Sm)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let confirm = confirm.clone();
                        this.state.update(cx, |s, cx| match confirm {
                            Confirm::SignOut(id) => s.sign_out_antigravity(&id, cx),
                            Confirm::Remove(id) => {
                                let operation = json!({ "type": "removeAccount", "accountId": id });
                                s.mutate_antigravity(operation, cx)
                            }
                        })
                    })),
            ))
            .child(target(
                "antigravity-confirm-cancel",
                Button::new("antigravity-confirm-cancel", label("Cancel", "取消"))
                    .variant(ButtonVariant::Ghost)
                    .size(ControlSize::Sm)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |s, cx| {
                            s.provider_settings.antigravity.confirm = None;
                            cx.notify();
                        })
                    })),
            ))
            .into_any_element()
    }
}

#[cfg(test)]
#[path = "settings_antigravity_tests.rs"]
mod tests;
