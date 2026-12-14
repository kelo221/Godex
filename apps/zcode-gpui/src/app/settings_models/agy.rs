//! Antigravity's catalog is independent of the ChatGPT account. Choosing a
//! variant here also configures delegation, but only the composer switches providers.
use crate::app::root::RootView;
use crate::app::settings_rows::{ControlWidth, settings_card, settings_row};
use crate::shared::i18n::label;
use crate::shared::theme::{active_theme, font_size_sm};
use ely_gpui_component::{
    buttons::{Button, ButtonVariant},
    forms::{Choice, Select, Switch},
    primitives::Tooltip,
    theme::ControlSize,
};
use gpui::{AnyElement, Context, div, prelude::*, px, relative};
use jiff::{Timestamp, tz::TimeZone};

impl RootView {
    pub(super) fn agy_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let agy = &self.state.read(cx).native.agy;
        let refresh = div().child(
            Button::new(
                "agy-refresh",
                if agy.busy {
                    label("Refreshing…", "正在刷新…")
                } else {
                    label("Refresh", "刷新")
                },
            )
            .size(ControlSize::Sm)
            .variant(ButtonVariant::Outline)
            .disabled(agy.busy)
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.update(cx, |s, cx| s.refresh_agy(cx));
            })),
        );
        #[cfg(test)]
        let refresh = crate::app::test_support::track_children(refresh, vec!["agy-refresh".into()]);
        let hint = if agy.models.is_empty() {
            label(
                "Refresh to load models and quota from agy. If needed, sign in with agy login in a terminal.",
                "刷新以从 agy 加载模型和配额。如需登录，请在终端运行 agy login。",
            )
        } else {
            label(
                "Choose Antigravity in a new chat’s model menu to use the sandboxed CLI.",
                "在新对话的模型菜单中选择 Antigravity 即可使用沙盒中的 CLI。",
            )
        };
        let mut rows = vec![settings_row(
            "Antigravity",
            Some(hint.into()),
            refresh,
            ControlWidth::Default,
        )];
        if let Some(error) = &agy.error {
            rows.push(
                div()
                    .px_4()
                    .py_2()
                    .text_size(px(font_size_sm()))
                    .text_color(active_theme().destructive)
                    .child(error.clone())
                    .into_any_element(),
            );
        }
        if !agy.models.is_empty() {
            let state = self.state.clone();
            let choices = agy
                .models
                .iter()
                .map(|(id, name)| Choice::new(id.clone(), name.clone()));
            let select = Select::new("agy-model", choices)
                .placeholder(label("Choose model", "选择模型"))
                .disabled(agy.busy)
                .on_change(move |id, _, cx| {
                    state.update(cx, |s, cx| {
                        if s.native.agy.select(id) {
                            cx.notify();
                        }
                    });
                });
            let select = match &agy.selected {
                Some(id) => select.selected(id.clone()),
                None => select,
            };
            let select = div().w_full().child(select);
            #[cfg(test)]
            let select = crate::app::test_support::track_children(select, vec!["agy-model".into()]);
            rows.push(settings_row(
                label("Antigravity model", "Antigravity 模型"),
                agy.selected.clone().map(Into::into),
                select,
                ControlWidth::Wide,
            ));
        }
        if !agy.models.is_empty() || agy.delegate {
            let state = self.state.clone();
            let switch = div().child(
                Switch::new("agy-delegate", agy.delegate)
                    .disabled(!agy.delegate && agy.model().is_none())
                    .on_change(move |enabled, _, cx| {
                        state.update(cx, |s, cx| {
                            s.native.agy.set_delegate(enabled);
                            cx.notify();
                        });
                    }),
            );
            #[cfg(test)]
            let switch =
                crate::app::test_support::track_children(switch, vec!["agy-delegate".into()]);
            rows.push(settings_row(
                label("Allow Codex to delegate", "允许 Codex 委派任务"),
                Some(label(
                    "In new chats, Codex may send individual tasks to this Antigravity model in the current workspace. Changing the model turns delegation off.",
                    "在新对话中，Codex 可以将当前工作区的单项任务发送给此 Antigravity 模型。更换模型会关闭委派。",
                ).into()),
                switch,
                ControlWidth::Default,
            ));
        }
        if agy.quota.is_empty() && !agy.models.is_empty() {
            rows.push(
                div()
                    .px_4()
                    .py_2()
                    .text_size(px(font_size_sm()))
                    .text_color(active_theme().subtle)
                    .child(label(
                        "Antigravity quota unavailable",
                        "暂无 Antigravity 配额信息",
                    ))
                    .into_any_element(),
            );
        }
        let now = Timestamp::now();
        let zone = TimeZone::try_system().unwrap_or(TimeZone::UTC);
        for (index, (name, left, reset)) in agy.quota.iter().enumerate() {
            let reset = reset.as_deref().and_then(|v| v.parse::<Timestamp>().ok());
            let expired = reset.is_some_and(|at| at <= now);
            let zone = zone.clone();
            let left = (*left).min(100);
            let text = if expired {
                label("Refresh quota", "请刷新配额").to_owned()
            } else {
                format!("{left}% {}", label("remaining", "剩余"))
            };
            let theme = active_theme();
            let meter = div()
                .w_full()
                .h(px(5.))
                .rounded_full()
                .overflow_hidden()
                .bg(theme.selected)
                .when(!expired, |track| {
                    track.child(
                        div()
                            .h_full()
                            .w(relative(f32::from(left) / 100.))
                            .rounded_full()
                            .bg(theme.brand),
                    )
                });
            rows.push(
                div()
                    .id(("agy-quota", index))
                    .px_4()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(px(font_size_sm()))
                    .text_color(theme.foreground)
                    .tooltip(Tooltip::rich(move |_, _| {
                        let tip = reset
                            .map(|at| {
                                let seconds = at.as_second() - Timestamp::now().as_second();
                                if seconds <= 0 {
                                    return label(
                                        "Reset time passed. Refresh usage.",
                                        "已到重置时间，请刷新用量。",
                                    )
                                    .to_owned();
                                }
                                let wait = crate::app::godex_usage::countdown(seconds);
                                let local = at
                                    .to_zoned(zone.clone())
                                    .strftime("%Y-%m-%d %H:%M:%S (UTC%:z)")
                                    .to_string();
                                label(
                                    &format!("Resets in {wait}\n{local}"),
                                    &format!("{wait}后重置\n{local}"),
                                )
                                .to_owned()
                            })
                            .unwrap_or_else(|| {
                                label("Reset time unavailable", "暂无重置时间").to_owned()
                            });
                        div().child(tip).into_any_element()
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(name.clone()))
                            .child(div().flex_none().text_color(theme.subtle).child(text)),
                    )
                    .child(meter)
                    .into_any_element(),
            );
        }
        settings_card(rows).into_any_element()
    }
}
