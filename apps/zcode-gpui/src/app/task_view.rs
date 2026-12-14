//! The checklist belongs to AppState. Only unfinished input belongs to this window.
use super::{root::RootView, store::AppState};
use crate::shared::i18n::label;
use crate::shared::theme::{active_theme, ui_size};
use crate::tasks::{Action, Board, Task};
use ely_gpui_component::buttons::{Button, ButtonVariant, IconButton};
use ely_gpui_component::forms::{Checkbox, Input, InputEvent, TextInput};
use ely_gpui_component::primitives::{IconName, Tooltip};
use ely_gpui_component::theme::ControlSize;
use gpui::{
    AnyElement, Context, Div, Entity, Focusable, KeyDownEvent, Window, div, prelude::*, px,
};
use std::collections::HashMap;

type Scope = (String, String);
pub(super) type TaskEditors = HashMap<Scope, TaskEditor>;

pub(super) struct TaskEditor {
    id: Option<String>,
    input: Entity<TextInput>,
}

fn scope(state: &AppState) -> Option<Scope> {
    Some((state.active_ws_key()?, state.active.clone()?))
}

fn target(_id: impl Into<String>, element: impl IntoElement) -> Div {
    let wrapper = div().child(element);
    #[cfg(test)]
    let wrapper = super::test_support::track_children(wrapper, vec![_id.into()]);
    wrapper
}

impl RootView {
    pub(super) fn task_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.state.read(cx);
        let board = state.task_board()?;
        let key = scope(state)?;
        let editor = self.task_editors.get(&key);
        let theme = active_theme();
        let mut panel = div()
            .w_full()
            .min_w_0()
            .flex_none()
            .mb_1()
            .flex()
            .flex_col()
            .text_size(px(ui_size(13.)))
            .text_color(theme.foreground)
            .when(!board.collapsed, |el| el.rounded_lg().bg(theme.panel).p_1())
            .child(self.task_header(&key, board, cx));
        if !board.collapsed {
            let rows = board
                .items
                .iter()
                .enumerate()
                .map(|(index, task)| self.task_row(&key, task, index, board.items.len(), cx));
            panel = panel.child(div().id("task-items").w_full().children(rows));
            if let Some(editor) = editor {
                panel = panel.child(self.task_field(key, editor, cx));
            }
        }
        Some(panel.into_any_element())
    }

    fn task_header(&self, key: &Scope, board: &Board, cx: &Context<Self>) -> Div {
        let total = board.items.len();
        let done = board.items.iter().filter(|task| task.done).count();
        let collapsed = board.collapsed;
        let text = if total == 0 {
            label("Tasks", "任务").to_owned()
        } else {
            format!("{}  {done}/{total}", label("Tasks", "任务"))
        };
        let toggle_key = key.clone();
        let toggle = Button::new("task-panel", text)
            .size(ControlSize::Sm)
            .icon(if collapsed {
                IconName::ChevronRight
            } else {
                IconName::ChevronDown
            })
            .variant(ButtonVariant::Ghost)
            .on_click(cx.listener(move |view, _, window, cx| {
                if !view.current_board(&toggle_key, cx) {
                    return;
                }
                view.change_task(Action::TogglePanel, cx);
                if !collapsed {
                    if let Some(editor) = view.task_editors.get(&toggle_key)
                        && editor.input.read(cx).focus_handle(cx).is_focused(window)
                    {
                        view.return_focus_to_composer(window, cx);
                    }
                } else if let Some(editor) = view.task_editors.get(&toggle_key) {
                    window.focus(&editor.input.read(cx).focus_handle(cx), cx);
                } else if total == 0 {
                    view.begin_task_edit(toggle_key.clone(), None, window, cx);
                }
            }));
        let editing = self.task_editors.contains_key(key);
        let mut header = div()
            .flex()
            .items_center()
            .min_w_0()
            .gap_1()
            .child(target("task-panel", toggle));
        if !editing {
            let key = key.clone();
            let add = IconButton::new("task-add", IconName::Plus)
                .tooltip(label("Add a task", "添加任务"))
                .size(ControlSize::Sm)
                .on_click(cx.listener(move |view, _, window, cx| {
                    if !view.current_board(&key, cx) {
                        return;
                    }
                    if collapsed {
                        view.change_task(Action::TogglePanel, cx);
                    }
                    view.begin_task_edit(key.clone(), None, window, cx);
                }));
            header = header.child(target("task-add", add));
        }
        let hint = if board.needs_review && done < total {
            Some(label("Review unfinished tasks", "查看未完成的任务"))
        } else if collapsed && editing {
            Some(label("Unsaved edit", "编辑未保存"))
        } else {
            None
        };
        header.when_some(hint, |el, text| {
            el.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(active_theme().warning)
                    .child(text),
            )
        })
    }

    fn task_row(
        &self,
        key: &Scope,
        task: &Task,
        index: usize,
        total: usize,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let theme = active_theme();
        let root = cx.weak_entity();
        let toggle_key = key.clone();
        let id = task.id.clone();
        let check = Checkbox::new(format!("task-toggle-{index}"), task.done)
            .label(task.text.clone())
            .on_change(move |_, _, cx| {
                let _ = root.update(cx, |view, cx| {
                    if view.current_board(&toggle_key, cx) {
                        view.change_task(Action::Toggle(id.clone()), cx);
                    }
                });
            });
        let controls = [
            (
                "up",
                IconName::ChevronUp,
                label("Move up", "上移"),
                index == 0,
            ),
            (
                "down",
                IconName::ChevronDown,
                label("Move down", "下移"),
                index + 1 == total,
            ),
            (
                "edit",
                IconName::Pencil,
                label("Edit task", "编辑任务"),
                self.task_editors.contains_key(key),
            ),
            (
                "remove",
                IconName::Trash2,
                label("Remove task", "移除任务"),
                self.task_editors.get(key).and_then(|e| e.id.as_ref()) == Some(&task.id),
            ),
        ];
        let buttons = controls.into_iter().map(|(kind, icon, tooltip, disabled)| {
            let name = format!("task-{kind}-{index}");
            let id = task.id.clone();
            let key = key.clone();
            let button = IconButton::new(name.clone(), icon)
                .size(ControlSize::Sm)
                .tooltip(tooltip)
                .disabled(disabled)
                .on_click(cx.listener(move |view, _, window, cx| {
                    if !view.current_board(&key, cx) {
                        return;
                    }
                    let action = match kind {
                        "up" => Action::Move(id.clone(), -1),
                        "down" => Action::Move(id.clone(), 1),
                        "remove" => Action::Remove(id.clone()),
                        _ => {
                            return view.begin_task_edit(key.clone(), Some(id.clone()), window, cx);
                        }
                    };
                    view.change_task(action, cx);
                }));
            target(name, button)
        });
        div()
            .id(format!("task-row-{}", task.id))
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .pl_2()
            .py_0p5()
            .rounded_md()
            .hover(|el| el.bg(theme.hover))
            .child(
                target(format!("task-toggle-{index}"), check)
                    .id("task-summary")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .tooltip(Tooltip::text(
                        task.proof
                            .as_ref()
                            .map(|note| format!("{}\n{}", task.text, note))
                            .unwrap_or_else(|| task.text.clone()),
                    ))
                    .when(task.done, |el| el.line_through().opacity(0.7)),
            )
            .when(task.awaiting && !task.done, |row| {
                row.child(
                    div()
                        .mx_1()
                        .text_color(theme.warning)
                        .child(label("Needs check", "待验证")),
                )
            })
            .when(task.proof.is_some(), |row| {
                row.child(
                    div()
                        .mx_1()
                        .text_color(theme.brand)
                        .child(label("Verified", "已验证")),
                )
            })
            .when(task.active && !task.done, |row| {
                row.child(
                    div()
                        .mx_1()
                        .text_color(theme.brand)
                        .child(label("Active", "进行中")),
                )
            })
            .when_some(task.owner.as_ref(), |row, owner| {
                row.child(
                    div()
                        .id("task-owner")
                        .max_w(px(112.))
                        .mx_1()
                        .truncate()
                        .text_color(theme.info)
                        .tooltip(Tooltip::text(owner.clone()))
                        .child(owner.clone()),
                )
            })
            .children(buttons)
    }

    fn current_board(&self, key: &Scope, cx: &Context<Self>) -> bool {
        let state = self.state.read(cx);
        scope(state).as_ref() == Some(key) && state.task_board().is_some()
    }

    fn change_task(&self, action: Action, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.edit_tasks(action, cx));
        cx.notify();
    }

    fn begin_task_edit(
        &mut self,
        key: Scope,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.task_editors.contains_key(&key) {
            return;
        }
        let seed = if let Some(id) = &id {
            let Some(task) = self
                .state
                .read(cx)
                .task_board()
                .and_then(|b| b.items.iter().find(|t| t.id == *id))
            else {
                return;
            };
            task.text.clone()
        } else {
            String::new()
        };
        let input = cx.new(|cx| {
            let mut field =
                TextInput::new(window, cx).placeholder(label("Task description", "任务描述"));
            field.set_text(seed, cx);
            field.select(0..field.text().len(), cx);
            field
        });
        let submit_key = key.clone();
        cx.subscribe_in(
            &input,
            window,
            move |view, _, event: &InputEvent, window, cx| match event {
                InputEvent::Changed => cx.notify(),
                InputEvent::Submit => view.finish_task_edit(&submit_key, true, window, cx),
                _ => {}
            },
        )
        .detach();
        window.focus(&input.read(cx).focus_handle(cx), cx);
        self.task_editors.insert(key, TaskEditor { id, input });
        cx.notify();
    }

    fn finish_task_edit(
        &mut self,
        key: &Scope,
        save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.current_board(key, cx) {
            return;
        }
        let Some(editor) = self.task_editors.get(key) else {
            return;
        };
        if save {
            let text = editor.input.read(cx).text().trim().to_owned();
            if text.is_empty() {
                return;
            }
            let action = match &editor.id {
                Some(id) => Action::Edit(id.clone(), text),
                None => Action::Add(text),
            };
            self.change_task(action, cx);
        }
        self.task_editors.remove(key);
        self.return_focus_to_composer(window, cx);
        cx.notify();
    }

    fn task_field(&self, key: Scope, editor: &TaskEditor, cx: &Context<Self>) -> Div {
        let save_key = key.clone();
        let save = Button::new(
            "task-save",
            if editor.id.is_some() {
                label("Save", "保存")
            } else {
                label("Add", "添加")
            },
        )
        .primary()
        .size(ControlSize::Sm)
        .disabled(editor.input.read(cx).text().trim().is_empty())
        .on_click(cx.listener(move |view, _, window, cx| {
            view.finish_task_edit(&save_key, true, window, cx)
        }));
        let cancel_key = key.clone();
        let cancel = IconButton::new("task-cancel", IconName::X)
            .size(ControlSize::Sm)
            .tooltip(label("Cancel", "取消"))
            .on_click(cx.listener(move |view, _, window, cx| {
                view.finish_task_edit(&cancel_key, false, window, cx)
            }));
        div()
            .flex()
            .items_center()
            .gap_1()
            .pt_1()
            .on_key_down(cx.listener(move |view, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    cx.stop_propagation();
                    view.finish_task_edit(&key, false, window, cx);
                }
            }))
            .child(
                target(
                    "task-input",
                    Input::new(&editor.input).size(ControlSize::Sm),
                )
                .flex_1()
                .min_w_0(),
            )
            .child(target("task-save", save))
            .child(target("task-cancel", cancel))
    }
}

#[cfg(test)]
#[path = "task_view_tests.rs"]
mod tests;
