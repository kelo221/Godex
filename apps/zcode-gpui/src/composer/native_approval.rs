//! Ely owns popup placement, focus and dismissal. Only the open popup can
//! hold a pending Full access confirmation. Chat state owns the actual profile.
use crate::app::{root::RootView, store::AppState};
use crate::shared::{
    i18n::label,
    theme::{HOVER, MUTED, TEXT, UI_FONT, WARNING, ui_size},
    theme_colors::color as rgb,
};
use ely_gpui_component::{
    buttons::{Button, ButtonVariant, ToggleButton, ToggleItem},
    overlays::Popover,
    primitives::{FocusNext, FocusPrev, FocusRing, Icon, IconName, Tooltip},
    theme::{ControlSize, IconSize},
};
use godex_codex_bridge::ChatMode;
use gpui::{
    App, Context, Div, Entity, MouseButton, Role, Window, div, prelude::*, px, transparent_black,
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
};

#[derive(Clone, Copy)]
struct OptionRow {
    id: &'static str,
    mode: ChatMode,
    title: &'static str,
    description: &'static str,
    icon: IconName,
}

fn options() -> [OptionRow; 3] {
    [
        OptionRow {
            id: "approve-ask",
            mode: ChatMode::Ask,
            title: label("Ask for approval", "请求批准"),
            description: label(
                "Ask before editing files outside the workspace or accessing the internet.",
                "编辑工作区以外的文件或访问互联网前先询问。",
            ),
            icon: IconName::Shield,
        },
        OptionRow {
            id: "approve-auto",
            mode: ChatMode::AutoReview,
            title: label("Approve for me", "代我批准"),
            description: label(
                "Ask only when Codex detects a potentially unsafe action.",
                "仅在 Codex 检测到可能不安全的操作时询问。",
            ),
            icon: IconName::Sparkles,
        },
        OptionRow {
            id: "approve-full",
            mode: ChatMode::FullAccess,
            title: label("Full access", "完全访问"),
            description: label(
                "Unrestricted access to files and the internet.",
                "不受限制地访问文件和互联网。",
            ),
            icon: IconName::LockOpen,
        },
    ]
}

impl OptionRow {
    fn color(self) -> u32 {
        if self.mode == ChatMode::FullAccess {
            WARNING
        } else {
            TEXT
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Target {
    key: String,
    generation: u64,
    account: u64,
    mode: (bool, ChatMode),
}

impl Target {
    fn current(s: &AppState) -> Self {
        Self {
            key: s.composer_draft_key(),
            generation: s.navigation_generation,
            account: s.native_mode_epoch(),
            mode: s.native_mode(),
        }
    }

    fn apply(&self, state: &Entity<AppState>, plan: bool, mode: ChatMode, cx: &mut App) {
        state.update(cx, |s, cx| {
            // 弹窗可能来自切换账号、会话或模式之前，旧回调不能为新的目标授予权限。
            if *self == Self::current(s) {
                s.set_native_mode(plan, mode, cx);
            }
        });
    }
}

type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

fn confirmation(target: Target, state: Entity<AppState>, close: Dismiss) -> Div {
    let dismiss = close.clone();
    let actions = div()
        .flex()
        .justify_end()
        .gap_2()
        .child(
            Button::new("cancel-full", label("Cancel", "取消"))
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, window, cx| dismiss(window, cx)),
        )
        .child(
            Button::new("confirm-full", label("Allow full access", "允许完全访问"))
                .variant(ButtonVariant::Danger)
                .on_click(move |_, window, cx| {
                    close(window, cx);
                    target.apply(&state, false, ChatMode::FullAccess, cx);
                }),
        );
    #[cfg(test)]
    let actions = crate::app::test_support::track_children(
        actions,
        vec!["cancel-full".into(), "confirm-full".into()],
    );
    div().flex().flex_col().gap_3()
        .child(div().text_color(rgb(WARNING)).child(label("Allow full access for this chat?", "允许此对话完全访问？")))
        .child(label(
            "Codex can change or delete files anywhere and send data over the internet without asking.",
            "Codex 可在不询问的情况下更改或删除任意位置的文件，并通过互联网发送数据。",
        ))
        .child(actions)
}

fn picker(target: Target, state: Entity<AppState>, selected: OptionRow, cx: &App) -> Popover {
    let color = rgb(selected.color());
    let trigger = div()
        .id("codex-mode")
        .role(Role::Button)
        .aria_label(selected.title)
        .tab_index(0)
        .focus_ring(cx)
        .flex()
        .items_center()
        .h(px(28.))
        .gap_1()
        .px_1()
        .rounded_md()
        .border_1()
        .border_color(transparent_black())
        .text_size(px(ui_size(13.)))
        .text_color(color)
        .cursor_pointer()
        .hover(|s| s.bg(rgb(HOVER)))
        .tooltip(Tooltip::text(selected.description))
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .child(Icon::new(selected.icon).size(IconSize::Sm).color(color))
        .child(selected.title)
        .child(
            Icon::new(IconName::ChevronDown)
                .size(IconSize::Xs)
                .color(color),
        );
    let mut hash = DefaultHasher::new();
    target.key.hash(&mut hash);
    let id = format!(
        "approval-{}-{}-{}-{}",
        target.account,
        target.generation,
        selected.id,
        hash.finish()
    );
    Popover::with_opener(
        id.clone(),
        move |toggle| {
            trigger.on_click(move |_, window, cx| {
                cx.stop_propagation();
                toggle(window, cx);
            })
        },
        move |close, window, cx| {
            let confirming =
                window.use_keyed_state(format!("confirm-{id}"), cx, |_, _| None::<Target>);
            // Ely 的焦点范围在菜单外层，先聚焦面板，方向键才能在第一次按下时进入选项。
            let focus = window.use_keyed_state(format!("focus-{id}"), cx, |window, cx| {
                let focus = cx.focus_handle().tab_index(0).tab_stop(false);
                window.focus(&focus, cx);
                focus
            });
            let panel = div()
                .track_focus(focus.read(cx))
                .tab_index(0)
                .tab_stop(false)
                .font_family(UI_FONT)
                .w(px(320.))
                .text_size(px(ui_size(13.)))
                .text_color(rgb(TEXT));
            if let Some(original) = confirming.read(cx) {
                return panel.child(confirmation(original.clone(), state, close));
            }
            let rows = panel
                .flex()
                .flex_col()
                .gap_1()
                .on_key_down(|event, window, cx| {
                    match event.keystroke.key.as_str() {
                        "down" => window.dispatch_action(Box::new(FocusNext), cx),
                        "up" => window.dispatch_action(Box::new(FocusPrev), cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                })
                .children(options().map(|option| {
                    let state = state.clone();
                    let close = close.clone();
                    let target = target.clone();
                    let confirming = confirming.clone();
                    let checked = option.mode == selected.mode;
                    let color = rgb(option.color());
                    div()
                        .id(option.id)
                        .role(Role::Button)
                        .aria_label(option.title)
                        .aria_description(option.description)
                        .aria_selected(checked)
                        .tab_index(0)
                        .focus_ring(cx)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_3()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(transparent_black())
                        .hover(|s| s.bg(rgb(HOVER)))
                        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                        .child(Icon::new(option.icon).color(color))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().text_color(color).child(option.title))
                                .child(
                                    div()
                                        .text_size(px(ui_size(12.)))
                                        .text_color(rgb(MUTED))
                                        .child(option.description),
                                ),
                        )
                        .child(div().w(px(16.)).when(checked, |slot| {
                            slot.child(Icon::new(IconName::Check).color(color))
                        }))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            if option.mode == ChatMode::FullAccess && !checked {
                                confirming.update(cx, |pending, cx| {
                                    *pending = Some(target.clone());
                                    cx.notify();
                                });
                            } else {
                                close(window, cx);
                                if !checked {
                                    target.apply(&state, false, option.mode, cx);
                                }
                            }
                        })
                }));
            #[cfg(test)]
            let rows = crate::app::test_support::track_children(
                rows,
                options().map(|o| o.id.to_owned()).to_vec(),
            );
            rows
        },
    )
}

impl RootView {
    pub(super) fn native_approval_controls(&self, cx: &mut Context<Self>) -> Div {
        let state = self.state.clone();
        let target = Target::current(state.read(cx));
        let (plan, approval) = target.mode;
        let selected = options()
            .into_iter()
            .find(|o| o.mode == approval)
            .unwrap_or(options()[0]);
        let read = label("Read only", "只读");
        let tip = if plan {
            format!(
                "{} · {}",
                label("Turn off Plan to restore", "关闭规划模式以恢复"),
                selected.title
            )
        } else {
            label("Plan without making changes", "只读规划，不做更改").to_owned()
        };
        let row = div().flex().items_center().gap_1().flex_wrap();
        let row = if plan {
            row.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(ui_size(13.)))
                    .text_color(rgb(MUTED))
                    .child(
                        Icon::new(IconName::Lock)
                            .size(IconSize::Sm)
                            .color(rgb(MUTED)),
                    )
                    .child(read),
            )
        } else {
            row.child(picker(target.clone(), state.clone(), selected, cx))
        };
        let row = row.child(
            ToggleButton::new(
                "codex-plan",
                ToggleItem::new("plan")
                    .label(label("Plan", "规划"))
                    .icon(IconName::Lightbulb)
                    .tooltip(tip),
                plan,
            )
            .size(ControlSize::Sm)
            .on_toggle(move |next, _, cx| target.apply(&state, next, approval, cx)),
        );
        #[cfg(test)]
        if cx.has_global::<crate::app::test_support::TestLabels>() {
            let title = if plan { read } else { selected.title };
            cx.global_mut::<crate::app::test_support::TestLabels>()
                .0
                .insert("codex-mode".into(), title.into());
        }
        #[cfg(test)]
        let row = crate::app::test_support::track_children(
            row,
            vec!["codex-mode".into(), "codex-plan".into()],
        );
        row
    }
}
