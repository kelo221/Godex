//! Buttons of one Antigravity account row (PROVIDER_SETTINGS.md › Antigravity).

use crate::app::root::RootView;
use crate::app::settings_antigravity_form::target;
use crate::provider_settings::antigravity::{
    Account, AccountStatus, AntigravityView, Confirm, Editing,
};
use crate::shared::i18n::label;
use ely_gpui_component::buttons::{Button, ButtonVariant, IconButton};
use ely_gpui_component::primitives::IconName;
use ely_gpui_component::theme::ControlSize;
use gpui::{AnyElement, Context, IntoElement, SharedString, div, prelude::*};
use serde_json::json;

impl RootView {
    pub(crate) fn antigravity_row_actions(
        &mut self,
        view: &AntigravityView,
        account: &Account,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let signing_in = self
            .state
            .read(cx)
            .provider_settings
            .antigravity
            .sign_in
            .is_some();
        let id = account.id.clone();
        let mut actions = div().flex().items_center().gap_1();
        for (up, icon) in [(true, IconName::ChevronUp), (false, IconName::ChevronDown)] {
            let order = view.moved_order(&id, up);
            let name = format!("antigravity-{}-{id}", if up { "up" } else { "down" });
            actions = actions.child(target(
                name.clone(),
                IconButton::new(SharedString::from(name), icon)
                    .size(ControlSize::Sm)
                    .tooltip(if up {
                        label("Move up", "上移")
                    } else {
                        label("Move down", "下移")
                    })
                    .disabled(busy || order.is_none())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(order) = order.clone() {
                            let operation =
                                json!({ "type": "reorderAccounts", "accountIds": order });
                            this.state
                                .update(cx, |s, cx| s.mutate_antigravity(operation, cx));
                        }
                    })),
            ));
        }
        match account.status {
            AccountStatus::SignedOut | AccountStatus::Error => {
                // Google 登录要启动 agy；Key 账号只校验已存配置，不需要 CLI。
                let cli_missing = account.google() && view.cli.status != "ready";
                let name = format!("antigravity-signin-{id}");
                let account_id = id.clone();
                actions = actions.child(target(
                    name.clone(),
                    Button::new(SharedString::from(name), label("Sign in", "登录"))
                        .icon(IconName::LogIn)
                        .size(ControlSize::Sm)
                        .disabled(busy || signing_in || cli_missing)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(form) = this.settings.antigravity_form.as_ref() {
                                form.callback.update(cx, |input, cx| input.set_text("", cx));
                            }
                            let account_id = account_id.clone();
                            this.state
                                .update(cx, |s, cx| s.start_antigravity_sign_in(&account_id, cx));
                        })),
                ));
            }
            AccountStatus::SignedIn => {
                let name = format!("antigravity-signout-{id}");
                let account_id = id.clone();
                actions = actions.child(target(
                    name.clone(),
                    Button::new(SharedString::from(name), label("Sign out", "退出登录"))
                        .icon(IconName::LogOut)
                        .variant(ButtonVariant::Outline)
                        .size(ControlSize::Sm)
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let account_id = account_id.clone();
                            this.set_antigravity_confirm(Confirm::SignOut(account_id), cx);
                        })),
                ));
            }
            AccountStatus::SigningIn => {}
        }
        if view.active_account.as_deref() != Some(id.as_str()) {
            let name = format!("antigravity-use-{id}");
            let account_id = id.clone();
            actions = actions.child(target(
                name.clone(),
                Button::new(SharedString::from(name), label("Use", "使用"))
                    .variant(ButtonVariant::Outline)
                    .size(ControlSize::Sm)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let operation =
                            json!({ "type": "setActiveAccount", "accountId": account_id });
                        this.state
                            .update(cx, |s, cx| s.mutate_antigravity(operation, cx));
                    })),
            ));
        }
        let edit_name = format!("antigravity-edit-{id}");
        let edit_id = id.clone();
        actions = actions.child(target(
            edit_name.clone(),
            IconButton::new(SharedString::from(edit_name), IconName::Pencil)
                .tooltip(label("Edit", "编辑"))
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let account = Some(edit_id.clone());
                    this.state.update(cx, |s, cx| {
                        let page = &mut s.provider_settings.antigravity;
                        page.editing = Some(Editing { account });
                        page.confirm = None;
                        cx.notify();
                    })
                })),
        ));
        let remove_name = format!("antigravity-remove-{id}");
        actions
            .child(target(
                remove_name.clone(),
                IconButton::new(SharedString::from(remove_name), IconName::Trash2)
                    .tooltip(label("Remove account", "移除账号"))
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_antigravity_confirm(Confirm::Remove(id.clone()), cx);
                    })),
            ))
            .into_any_element()
    }

    fn set_antigravity_confirm(&mut self, confirm: Confirm, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            let page = &mut s.provider_settings.antigravity;
            page.confirm = Some(confirm);
            page.editing = None;
            cx.notify();
        });
    }
}
