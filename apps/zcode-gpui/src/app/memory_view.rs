//! Settings → Memory. All choices refer to the current scanned report.
use super::memory_actions::Action;
use super::root::RootView;
use super::settings_rows::{ControlWidth, settings_card, settings_row};
use crate::godex_memory::{Entry, Status};
use crate::shared::i18n::label;
use crate::shared::selectable::SelectableText;
use crate::shared::theme::{MONO_FONT, active_theme, ui_size};
use ely_gpui_component::buttons::{Button, ButtonVariant};
use ely_gpui_component::forms::{Choice, Select, Switch};
use ely_gpui_component::theme::ControlSize;
use gpui::{AnyElement, Context, Div, SharedString, div, prelude::*, px};
use std::collections::BTreeSet;

#[derive(Default)]
struct Comparison<'a> {
    projects: BTreeSet<&'a str>,
    counts: [usize; 4],
    review: Vec<usize>,
}

impl<'a> Comparison<'a> {
    fn new(report: &'a [Entry], filter: Option<&str>) -> Self {
        let mut result = Self::default();
        for (index, entry) in report.iter().enumerate() {
            let project = entry.project.as_deref().unwrap_or_default();
            result.projects.insert(project);
            if filter.is_some_and(|p| p != project) {
                continue;
            }
            let slot = match entry.status {
                Status::Imported => 0,
                Status::Missing => 1,
                Status::Updated => 2,
                Status::Conflict => 3,
            };
            result.counts[slot] += 1;
            if entry.status != Status::Imported {
                result.review.push(index);
            }
        }
        result
    }

    fn summary(&self) -> String {
        let [imported, missing, updated, conflicts] = self.counts;
        label(
            &format!("Imported {imported} · Missing {missing} · Updated {updated} · Conflicts {conflicts}"),
            &format!("已导入 {imported} · 缺少 {missing} · 已更新 {updated} · 冲突 {conflicts}"),
        ).to_owned()
    }
}

fn project_name(project: &str) -> &str {
    if project.is_empty() {
        label("No project", "未关联项目")
    } else {
        project
    }
}

fn tracked(_id: &'static str, element: Div) -> Div {
    #[cfg(test)]
    let element = crate::app::test_support::track_children(element, vec![_id.into()]);
    element
}

fn button(
    id: &'static str,
    text: &'static str,
    disabled: bool,
    action: impl Fn() -> Action + 'static,
    cx: &mut Context<RootView>,
) -> Div {
    tracked(
        id,
        div().child(
            Button::new(id, text)
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Outline)
                .disabled(disabled)
                .on_click(cx.listener(move |view, _, _, cx| view.memory_action(action(), cx))),
        ),
    )
}

impl RootView {
    pub(super) fn memory_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.settings.parity;
        let root = cx.weak_entity();
        let check = button(
            "memory-check",
            label("Check parity", "检查差异"),
            state.busy,
            || Action::Check,
            cx,
        );
        let startup = Switch::new("memory-startup", state.startup)
            .disabled(state.busy)
            .on_change(move |on, _, cx| {
                let _ = root.update(cx, |view, cx| view.memory_action(Action::Startup(on), cx));
            });
        let mut rows = vec![
            settings_row(
                label("Codex memory", "Codex 记忆"),
                Some(label(
                    "Compare local Codex summaries and notes with Godex. Imports leave Codex unchanged.",
                    "比较本地 Codex 摘要、笔记与 Godex 中的记录。导入不会修改 Codex。",
                ).into()),
                check, ControlWidth::Default,
            ),
            settings_row(
                label("Check at startup", "启动时检查"),
                Some(label("Only compare. Never import automatically.", "启动时只比较，不自动导入。").into()),
                tracked("memory-startup", div().child(startup)), ControlWidth::Default,
            ),
        ];
        let message = if state.busy {
            Some(label("Working…", "正在处理…"))
        } else {
            state.message.as_deref()
        };
        if let Some(message) = message {
            rows.push(
                div()
                    .px_4()
                    .py_2()
                    .text_color(active_theme().foreground)
                    .child(message.to_owned())
                    .into_any_element(),
            );
        }
        if let Some(report) = &state.report {
            let comparison = Comparison::new(report, state.project.as_deref());
            let all = Choice::new("", label("All projects", "所有项目"));
            // Prefix even an empty project so that unscoped notes and all projects stay distinct.
            let projects = comparison
                .projects
                .iter()
                .map(|p| Choice::new(format!("/{p}"), project_name(p).to_owned()));
            let select = Select::new("memory-project", std::iter::once(all).chain(projects))
                .selected(
                    state
                        .project
                        .as_ref()
                        .map(|p| format!("/{p}"))
                        .unwrap_or_default(),
                )
                .disabled(state.busy || report.is_empty())
                .on_change(cx.listener(|view, value: &SharedString, _, cx| {
                    view.memory_action(
                        Action::Project(value.strip_prefix('/').map(str::to_owned)),
                        cx,
                    );
                }));
            rows.push(settings_row(
                label("Project", "项目"),
                Some(comparison.summary().into()),
                tracked("memory-project", div().w_full().child(select)),
                ControlWidth::Wide,
            ));
            let review = button(
                "memory-review",
                if state.reviewing {
                    label("Close review", "结束审阅")
                } else {
                    label("Review changes", "审阅变更")
                },
                state.busy || comparison.review.is_empty(),
                || Action::Review,
                cx,
            );
            let import = button(
                "memory-import-missing",
                label("Import missing", "导入缺少的记录"),
                state.busy || comparison.counts[1] == 0,
                || Action::ImportMissing,
                cx,
            );
            rows.push(
                div()
                    .px_4()
                    .py_3()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .child(import)
                    .child(review)
                    .child(
                        div().w_full().text_color(active_theme().subtle).child(label(
                            "Codex can use imports after v2 memory consolidation. The legacy GCode backend uses separate memory.",
                            "Codex 在整理 v2 记忆后可使用导入的记录。原有的 GCode 后端使用独立的记忆。",
                        )),
                    )
                    .into_any_element(),
            );
            if state.reviewing && !comparison.review.is_empty() {
                rows.push(self.memory_review(report, &comparison.review, cx));
            }
        }
        settings_card(rows).into_any_element()
    }

    fn memory_review(
        &self,
        report: &[Entry],
        indices: &[usize],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.settings.parity;
        let selected = state.selected.filter(|i| indices.contains(i));
        let choices = indices.iter().map(|&index| {
            let entry = &report[index];
            let status = match entry.status {
                Status::Missing => label("Missing", "缺少"),
                Status::Updated => label("Updated", "已更新"),
                Status::Conflict => label("Conflict", "冲突"),
                Status::Imported => unreachable!(),
            };
            let project = project_name(entry.project.as_deref().unwrap_or_default());
            Choice::new(index.to_string(), format!("{} · {project}", entry.title)).note(status)
        });
        let select = Select::new("memory-note", choices)
            .placeholder(label("Choose a note to review", "选择要审阅的笔记"))
            .selected(selected.map(|i| i.to_string()).unwrap_or_default())
            .disabled(state.busy)
            .on_change(cx.listener(|view, value: &SharedString, _, cx| {
                if let Ok(index) = value.parse() {
                    view.memory_action(Action::Select(index), cx);
                }
            }));
        let mut panel = div()
            .p_4()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(tracked("memory-note", div().w_full().child(select)));
        if let Some(index) = selected {
            let entry = &report[index];
            panel = panel.child(note_text(
                "memory-source",
                index,
                label("Codex source", "Codex 来源"),
                &entry.source,
            ));
            if let Some(local) = &entry.local {
                panel = panel.child(note_text(
                    "memory-local",
                    index,
                    label("Current Godex note", "当前 Godex 笔记"),
                    local,
                ));
            }
            let apply = match entry.status {
                Status::Missing => label("Import this note", "导入此笔记"),
                Status::Updated => label("Update this note", "更新此笔记"),
                Status::Conflict => {
                    panel = panel.child(div().text_color(active_theme().warning).child(label(
                        "Godex will back up your edits before replacing this note with the Codex version.",
                        "Godex 会先备份本地修改，再用 Codex 版本替换此笔记。",
                    )));
                    label("Back up and replace", "备份并替换")
                }
                Status::Imported => unreachable!(),
            };
            panel = panel.child(div().flex().justify_end().child(button(
                "memory-apply",
                apply,
                state.busy,
                move || Action::Apply(index),
                cx,
            )));
        }
        panel.into_any_element()
    }
}

fn note_text(id: &'static str, index: usize, title: &'static str, body: &str) -> Div {
    let theme = active_theme();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .child(div().text_color(theme.subtle).child(title))
        .child(
            div()
                .id((id, index))
                .w_full()
                .max_h(px(180.))
                .overflow_y_scroll()
                .p_3()
                .bg(theme.background)
                .rounded_md()
                .font_family(MONO_FONT)
                .text_size(px(ui_size(13.)))
                .text_color(theme.foreground)
                .child(SelectableText::new("memory-body", body.to_owned())),
        )
}

#[cfg(test)]
#[path = "memory_view_tests.rs"]
mod tests;
