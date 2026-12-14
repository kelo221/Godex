//! Native controls project the account catalog directly. The workspace's
//! GCode provider, draft overrides and session configuration stay untouched.
use super::godex_selectors::{effort_trigger, model_trigger};
use crate::app::{root::RootView, settings::SettingsSection};
use crate::shared::{
    i18n::label,
    theme::{MUTED, TEXT, ui_size},
    theme_colors::color as rgb,
};
use ely_gpui_component::{
    buttons::{Button, ButtonVariant},
    menus::{Menu, MenuItem},
    primitives::Tooltip,
    theme::ControlSize,
};
use gpui::{Context, Div, div, prelude::*, px};

fn cache_anchor(c: &crate::conversation::model::ConversationState, agy: bool) -> Option<u64> {
    use crate::conversation::model::Row;
    if agy {
        return None;
    }
    c.rows
        .values()
        .rev()
        .find_map(|row| match row {
            Row::UserInput { created_at, .. } | Row::AssistantText { created_at, .. } => {
                Some(*created_at)
            }
            _ => None,
        })
        .flatten()
        .filter(|at| *at > 0)
}

fn cache_seconds(at: u64, now: u64) -> u64 {
    1800_u64.saturating_sub(now.saturating_sub(at) / 1000)
}

#[derive(IntoElement)]
struct CacheTimer(u64);

struct CacheClock {
    at: u64,
    _ticker: gpui::Task<()>,
}

impl RenderOnce for CacheTimer {
    fn render(self, window: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        let at = self.0;
        // 仅刷新当前可见的计时器。切换会话或恢复窗口时按消息时间重算，避免重复计时和休眠漂移。
        window.use_keyed_state(
            format!("codex-cache-{at}"),
            cx,
            |_, cx: &mut Context<CacheClock>| {
                let ticker = cx.spawn(async move |this, cx| {
                    loop {
                        let now = crate::shared::local_time::now_ms();
                        if cache_seconds(at, now) == 0 {
                            break;
                        }
                        let wait = 1000 - now.saturating_sub(at) % 1000;
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(wait))
                            .await;
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            break;
                        }
                    }
                });
                CacheClock {
                    at,
                    _ticker: ticker,
                }
            },
        )
    }
}

impl Render for CacheClock {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        let left = cache_seconds(self.at, crate::shared::local_time::now_ms());
        let caption = if left == 0 {
            label("Cache may be stale", "缓存可能已过期").to_owned()
        } else {
            format!(
                "{} {:02}:{:02}",
                label("Cache", "缓存"),
                left / 60,
                left % 60
            )
        };
        div()
            .id("codex-cache-timer")
            .px_1()
            .text_size(px(ui_size(12.)))
            .font_family(crate::shared::theme::MONO_FONT)
            .text_color(rgb(if left == 0 { TEXT } else { MUTED }))
            .tooltip(Tooltip::text(label(
                "30-minute estimate from the last message. Actual cache lifetime may vary.",
                "从最后一条消息起估算 30 分钟，实际缓存有效期可能不同。",
            )))
            .child(caption)
    }
}

fn agy_plan() -> Div {
    let row = div()
        .flex()
        .items_center()
        .h(px(28.))
        .text_size(px(ui_size(13.)))
        .text_color(rgb(TEXT))
        .child(
            div()
                .id("agy-plan")
                .tooltip(Tooltip::text(label(
                    "Antigravity only supports Plan in this preview. Start a Codex chat for Regular mode.",
                    "此预览版中的 Antigravity 仅支持规划模式。使用常规模式请新建 Codex 对话。",
                )))
                .child(label("agy · Plan", "agy · 规划")),
        );
    #[cfg(test)]
    let row = crate::app::test_support::track_children(row, vec!["agy-plan".into()]);
    row
}

pub(super) fn legacy_label() -> impl IntoElement {
    div()
        .id("legacy-gcode")
        .text_size(px(ui_size(12.)))
        .text_color(rgb(MUTED))
        .tooltip(Tooltip::text(label(
            "Start a new chat to use Codex or Antigravity.",
            "新建对话即可使用 Codex 或 Antigravity。",
        )))
        .child(label("GCode (legacy)", "GCode（旧版）"))
}

pub(crate) fn effort_label(value: &str) -> String {
    match value {
        "none" => label("Off", "关闭"),
        "minimal" => label("Minimal", "最低"),
        "low" => label("Low", "低"),
        "medium" => label("Medium", "中"),
        "high" => label("High", "高"),
        "xhigh" => label("Extra high", "极高"),
        _ => return super::title_case(value),
    }
    .to_owned()
}

impl RootView {
    pub(super) fn native_mode_menu(&self, cx: &mut Context<Self>) -> Div {
        let s = self.state.read(cx);
        if s.uses_agy() {
            return agy_plan();
        }
        self.native_approval_controls(cx)
    }

    pub(super) fn native_selectors(&self, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let native = &state.native;
        let agy = state.uses_agy();
        let show_codex = (state.active.is_none() || !agy) && !native.models().is_empty();
        let show_agy = (state.active.is_none() || agy) && !native.agy.models.is_empty();
        // 原生选择器绕过旧工具栏，复用当前会话的用量环，避免切换时串用其他会话的数据。
        let conversation = state
            .active
            .as_ref()
            .and_then(|sid| state.conversations.get(sid));
        let context = conversation.and_then(|c| c.context_window.clone());
        let timer = conversation
            .and_then(|c| cache_anchor(c, agy))
            .map(CacheTimer);
        let row = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .min_w_0()
            .items_center()
            .children(timer)
            .children(context.map(crate::composer::context_ring::context_ring));
        let selected = native.selected().filter(|_| !agy).and_then(|(id, effort)| {
            native
                .models()
                .iter()
                .find(|m| m.id == id)
                .map(|m| (m, effort))
        });
        if !show_codex && !show_agy {
            let text = if agy || state.active.is_none() {
                label("Model settings", "模型设置")
            } else if native.signed_out() {
                label("Sign in with ChatGPT", "使用 ChatGPT 登录")
            } else {
                label("ChatGPT settings", "ChatGPT 设置")
            };
            let row = row.child(
                Button::new("codex-account", text)
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Ghost)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_settings_section(SettingsSection::Models, window, cx);
                    })),
            );
            #[cfg(test)]
            let row = crate::app::test_support::track_children(row, vec!["codex-account".into()]);
            return row;
        }
        let mut menu = Menu::new();
        if show_codex {
            let models = native.models().iter().map(|option| {
                let state = self.state.clone();
                let id = option.id.clone();
                MenuItem::radio(
                    option.name.clone(),
                    selected.is_some_and(|(m, _)| m.id == id),
                )
                .on_click(move |_, cx| {
                    state.update(cx, |s, cx| {
                        if s.choose_codex(&id) {
                            cx.notify();
                        }
                    });
                })
            });
            menu = menu.group("ChatGPT", models);
        }
        if show_agy {
            let models = native.agy.models.iter().map(|(id, name)| {
                let state = self.state.clone();
                let checked = agy && native.agy.selected.as_ref() == Some(id);
                let id = id.clone();
                MenuItem::radio(name.clone(), checked)
                    .disabled(native.agy.busy)
                    .on_click(move |_, cx| {
                        state.update(cx, |s, cx| {
                            if s.choose_agy(&id) {
                                cx.notify();
                            }
                        });
                    })
            });
            menu = menu.group("Antigravity", models);
        }
        let name = if agy {
            native
                .agy
                .models
                .iter()
                .find(|(id, _)| native.agy.selected.as_ref() == Some(id))
                .map(|(_, name)| name.clone())
        } else {
            selected.map(|(m, _)| m.name.clone())
        }
        .unwrap_or_else(|| {
            if show_agy && !show_codex {
                label("Choose Antigravity", "选择 Antigravity").into()
            } else {
                label("Choose model", "选择模型").into()
            }
        });
        let row = row.child(model_trigger("codex-model", name, menu));
        let effort = selected.and_then(|(model, effort)| effort.map(|v| (model, v)));
        let row = row.when_some(effort, |row, (model, current)| {
            let efforts = model.efforts.iter().map(|option| {
                let state = self.state.clone();
                let id = model.id.clone();
                let value = option.clone();
                MenuItem::radio(effort_label(option), current == option).on_click(move |_, cx| {
                    state.update(cx, |s, cx| {
                        // 已打开的菜单可能属于刷新前的模型，不能把旧选项写到新模型。
                        if s.native_chat()
                            && !s.uses_agy()
                            && s.native.selected().is_some_and(|(active, _)| active == id)
                            && s.native.select_effort(&value)
                        {
                            cx.notify();
                        }
                    });
                })
            });
            row.child(effort_trigger(
                "codex-effort",
                effort_label(current),
                Menu::new().group(label("Reasoning effort", "推理强度"), efforts),
            ))
        });
        #[cfg(test)]
        let row = crate::app::test_support::track_children(
            row,
            vec!["codex-model".into(), "codex-effort".into()],
        );
        row
    }
}

#[cfg(test)]
#[path = "native_selectors_tests.rs"]
mod tests;
