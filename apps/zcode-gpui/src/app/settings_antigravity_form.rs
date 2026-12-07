//! Antigravity add/edit form and the Google sign-in link panel
//! (PROVIDER_SETTINGS.md › Antigravity accounts). Inputs hold drafts only;
//! the agent's view stays the source of truth.

use crate::app::root::RootView;
use crate::provider_settings::antigravity::{
    AUTH_METHODS, Account, AntigravityView, Editing, needs_gcp, needs_key, uses_google_login,
};
use crate::shared::i18n::label;
use crate::shared::theme::{active_theme, font_size_sm, ui_size};
use ely_gpui_component::buttons::{Button, ButtonVariant};
use ely_gpui_component::forms::{Choice, Input, InputEvent, Select, TextInput};
use ely_gpui_component::theme::ControlSize;
use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, SharedString, Window, div, prelude::*, px,
};
use serde_json::{Map, Value, json};

pub(crate) fn method_label(method: &str) -> &'static str {
    match method {
        "oauth-personal" => label("Google account", "Google 账号"),
        "oauth-business" => label("Gemini Enterprise", "Gemini 企业版"),
        "gemini-api-key" => label("Gemini API key", "Gemini API 密钥"),
        "agent-platform" => "Agent Platform",
        _ => label("Unknown", "未知"),
    }
}

/// The form's current drafts.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Draft {
    pub label: String,
    pub method: String,
    pub project: String,
    pub location: String,
    pub api_key: String,
}

/// `addAccount` / `updateAccount` for the drafts; `None` while the label is
/// empty or the edited account is gone. Hidden fields are never sent, and a
/// blank key on edit keeps the stored one.
pub(crate) fn form_operation(
    account: Option<&Account>,
    editing: bool,
    draft: &Draft,
) -> Option<Value> {
    let name = draft.label.trim();
    if name.is_empty() || (editing && account.is_none()) {
        return None;
    }
    let mut op = Map::new();
    op.insert("label".into(), json!(name));
    match account {
        Some(account) => {
            op.insert("type".into(), json!("updateAccount"));
            op.insert("accountId".into(), json!(account.id));
            if draft.method != account.auth_method {
                op.insert("authMethod".into(), json!(draft.method));
            }
        }
        None => {
            op.insert("type".into(), json!("addAccount"));
            op.insert("authMethod".into(), json!(draft.method));
        }
    }
    if needs_gcp(&draft.method) {
        for (key, value) in [
            ("gcpProject", &draft.project),
            ("gcpLocation", &draft.location),
        ] {
            let value = value.trim();
            // 编辑时空串表示清除；新增时空字段不发送。
            if account.is_some() || !value.is_empty() {
                op.insert(key.into(), json!(value));
            }
        }
    }
    if needs_key(&draft.method) && !draft.api_key.is_empty() {
        op.insert("apiKey".into(), json!(draft.api_key));
    }
    Some(Value::Object(op))
}

pub(crate) struct AntigravityForm {
    /// What the inputs were last seeded for; reseeding drops the drafts.
    seeded: Option<Editing>,
    pub method: String,
    pub label: Entity<TextInput>,
    pub project: Entity<TextInput>,
    pub location: Entity<TextInput>,
    pub api_key: Entity<TextInput>,
    pub callback: Entity<TextInput>,
}

impl AntigravityForm {
    pub(crate) fn draft(&self, cx: &gpui::App) -> Draft {
        Draft {
            label: self.label.read(cx).text().to_owned(),
            method: self.method.clone(),
            project: self.project.read(cx).text().to_owned(),
            location: self.location.read(cx).text().to_owned(),
            api_key: self.api_key.read(cx).text().to_owned(),
        }
    }
}

fn input(
    placeholder: &str,
    masked: bool,
    window: &mut Window,
    cx: &mut Context<RootView>,
) -> Entity<TextInput> {
    let placeholder = placeholder.to_owned();
    let input = cx.new(|cx| {
        let input = TextInput::new(window, cx).placeholder(placeholder);
        if masked { input.masked() } else { input }
    });
    cx.subscribe(&input, |_: &mut RootView, _, event: &InputEvent, cx| {
        if *event == InputEvent::Changed {
            cx.notify();
        }
    })
    .detach();
    input
}

impl RootView {
    /// Creates the inputs once and reseeds them whenever the form opens for
    /// another target, so a closed form never leaks its drafts (or a key).
    pub(crate) fn sync_antigravity_form(
        &mut self,
        editing: Option<&Editing>,
        view: &AntigravityView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.antigravity_form.is_none() {
            let form = AntigravityForm {
                seeded: None,
                method: AUTH_METHODS[0].into(),
                label: input(label("Account name", "账号名称"), false, window, cx),
                project: input(label("GCP project ID", "GCP 项目 ID"), false, window, cx),
                location: input("us-central1", false, window, cx),
                api_key: input(label("API key", "API 密钥"), true, window, cx),
                callback: input("http://127.0.0.1:…/…", false, window, cx),
            };
            self.settings.antigravity_form = Some(form);
        }
        let form = self.settings.antigravity_form.as_mut().unwrap();
        if form.seeded.as_ref() == editing {
            return;
        }
        form.seeded = editing.cloned();
        let account = editing
            .and_then(|e| e.account.as_deref())
            .and_then(|id| view.account(id));
        form.method = match account {
            Some(account) => account.auth_method.clone(),
            // 已有 Google 登录账号时，新账号默认走 Key，避免一打开就是不可选的方法。
            None if view.google_holder(None).is_some() => "gemini-api-key".into(),
            None => AUTH_METHODS[0].into(),
        };
        let values = [
            (form.label.clone(), account.map(|a| a.label.clone())),
            (form.project.clone(), account.map(|a| a.gcp_project.clone())),
            (
                form.location.clone(),
                account.map(|a| a.gcp_location.clone()),
            ),
            (form.api_key.clone(), None),
        ];
        let key_hint = if account.is_some_and(|a| a.has_api_key) {
            label("Stored — leave blank to keep", "已保存，留空则保留")
        } else {
            label("API key", "API 密钥")
        };
        for (input, value) in values {
            input.update(cx, |input, cx| {
                input.set_text(value.unwrap_or_default(), cx)
            });
        }
        form.api_key
            .update(cx, |input, cx| input.set_placeholder(key_hint, cx));
    }

    pub(crate) fn save_antigravity_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.settings.antigravity_form.as_ref() else {
            return;
        };
        let draft = form.draft(cx);
        let state = &self.state.read(cx).provider_settings.antigravity;
        let Some(editing) = state.editing.clone() else {
            return;
        };
        let account = editing
            .account
            .as_deref()
            .and_then(|id| state.view.as_ref()?.account(id))
            .cloned();
        if let Some(op) = form_operation(account.as_ref(), editing.account.is_some(), &draft) {
            self.state.update(cx, |s, cx| s.mutate_antigravity(op, cx));
        }
    }

    pub(crate) fn render_antigravity_form(
        &mut self,
        view: &AntigravityView,
        editing: &Editing,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = active_theme();
        let Some(form) = self.settings.antigravity_form.as_ref() else {
            return div().into_any_element();
        };
        let draft = form.draft(cx);
        let holder = view
            .google_holder(editing.account.as_deref())
            .map(|a| a.label.clone());
        let choices = AUTH_METHODS.map(|method| {
            let choice = Choice::new(method, method_label(method));
            if holder.is_some() && uses_google_login(method) {
                choice.disabled()
            } else {
                choice
            }
        });
        let method = Select::new("antigravity-form-method", choices)
            .selected(SharedString::from(draft.method.clone()))
            .disabled(busy)
            .on_change(cx.listener(|this, value: &SharedString, _, cx| {
                if let Some(form) = this.settings.antigravity_form.as_mut() {
                    form.method = value.to_string();
                }
                cx.notify();
            }));
        let mut rows = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row(
                label("Name", "名称"),
                target("antigravity-form-label", Input::new(&form.label)),
            ))
            .child(row(
                label("Sign-in method", "登录方式"),
                target("antigravity-form-method", div().w(px(280.)).child(method)),
            ));
        if let Some(holder) =
            holder.filter(|_| uses_google_login(&draft.method) || editing.account.is_none())
        {
            rows = rows.child(note(
                &format!(
                    "{} \"{holder}\"",
                    label(
                        "agy keeps one Google login per computer; it is used by",
                        "agy 每台电脑只保留一个 Google 登录，已被以下账号使用："
                    )
                ),
                theme.subtle,
            ));
        }
        if needs_gcp(&draft.method) {
            rows = rows
                .child(row(
                    label("GCP project", "GCP 项目"),
                    target("antigravity-form-project", Input::new(&form.project)),
                ))
                .child(row(
                    label("GCP location", "GCP 区域"),
                    target("antigravity-form-location", Input::new(&form.location)),
                ));
        }
        if needs_key(&draft.method) {
            rows = rows.child(row(
                label("API key", "API 密钥"),
                target("antigravity-form-key", Input::new(&form.api_key)),
            ));
        }
        let account = editing.account.as_deref().and_then(|id| view.account(id));
        let can_save =
            !busy && form_operation(account, editing.account.is_some(), &draft).is_some();
        let save_text = if editing.account.is_some() {
            label("Save", "保存")
        } else {
            label("Add account", "添加账号")
        };
        let buttons = div()
            .flex()
            .gap_2()
            .child(target(
                "antigravity-form-save",
                Button::new("antigravity-form-save", save_text)
                    .size(ControlSize::Sm)
                    .disabled(!can_save)
                    .on_click(cx.listener(|this, _, _, cx| this.save_antigravity_form(cx))),
            ))
            .child(target(
                "antigravity-form-cancel",
                Button::new("antigravity-form-cancel", label("Cancel", "取消"))
                    .variant(ButtonVariant::Ghost)
                    .size(ControlSize::Sm)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |s, cx| {
                            s.provider_settings.antigravity.editing = None;
                            cx.notify();
                        })
                    })),
            ));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .child(rows)
            .child(buttons)
            .into_any_element()
    }
}

fn row(title: &str, control: impl IntoElement) -> AnyElement {
    let theme = active_theme();
    div()
        .flex()
        .items_center()
        .gap_3()
        .min_h(px(36.))
        .child(
            div()
                .w(px(120.))
                .flex_none()
                .text_size(px(ui_size(14.)))
                .text_color(theme.subtle)
                .child(title.to_owned()),
        )
        .child(div().flex_1().min_w_0().child(control))
        .into_any_element()
}

/// Wraps one control so tests can find and click it by `id`.
pub(crate) fn target(id: impl Into<String>, control: impl IntoElement) -> AnyElement {
    let wrapper = div().child(control);
    #[cfg(test)]
    let wrapper = crate::app::test_support::track_children(wrapper, vec![id.into()]);
    #[cfg(not(test))]
    let _ = id;
    wrapper.into_any_element()
}

pub(crate) fn note(text: &str, color: gpui::Rgba) -> AnyElement {
    div()
        .text_size(px(font_size_sm()))
        .text_color(color)
        .child(text.to_owned())
        .into_any_element()
}

#[cfg(test)]
#[path = "settings_antigravity_form_tests.rs"]
mod tests;
