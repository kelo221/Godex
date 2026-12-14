//! Desktop preview of completed activity. The existing list owns disclosure
//! and reads live conversation rows, including the latest diagnostics.
use super::noise_free::{self, Kind};
use super::tool_inputs::canonical_tool;
use crate::conversation::model::Row;
use crate::shared::i18n::{Locale, label};
use crate::shared::theme::{MUTED, ui_size};
use crate::shared::theme_colors::color as rgb;
use ely_gpui_component::motion::{Spinner, SpinnerStyle};
use ely_gpui_component::theme::IconSize;
use gpui::{AnyElement, div, prelude::*, px};

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Read,
    Search,
    Command,
    Edit,
}

fn action(row: &Row) -> Option<Action> {
    let Row::ToolCall {
        tool_name,
        label,
        status,
        input_text,
        output_text,
        display,
        ..
    } = row
    else {
        return None;
    };
    // 未知状态、审批、运行中和失败都必须保留原卡片，只有明确成功的常规操作可以收起。
    if status != "success"
        || display.as_ref().is_some_and(|d| {
            ["images", "media"].iter().any(|key| {
                d.get(*key)
                    .and_then(|v| v.as_array())
                    .is_some_and(|items| !items.is_empty())
            })
        })
    {
        return None;
    }
    let tool = canonical_tool(if tool_name.is_empty() {
        label
    } else {
        tool_name
    });
    match tool {
        "Read" if output_text.starts_with("[Attached image") || reads_image(input_text) => None,
        "Read" | "LS" | "WebFetch" => Some(Action::Read),
        "Grep" | "Glob" | "FindFiles" | "SearchCode" | "WebSearch" | "ToolSearch" => {
            Some(Action::Search)
        }
        "Bash" | "exec_command" | "shell_command" | "commandExecution" => Some(Action::Command),
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "apply_patch" => Some(Action::Edit),
        _ => None,
    }
}

fn reads_image(input: &str) -> bool {
    // 折叠判定也会扫描相邻行，先排除普通文件，避免反复解析整段 JSON。
    if !input
        .split('"')
        .any(|s| crate::files::image_preview::format(std::path::Path::new(s)).is_some())
    {
        return false;
    }
    let value = serde_json::from_str(input).ok();
    !super::tool_images::image_refs("Read", "success", value.as_ref(), None).is_empty()
}

pub(super) fn kind(row: &Row) -> Kind {
    match row {
        Row::ToolCall { .. } if action(row).is_none() => Kind::Keep,
        Row::Subagent { .. } => Kind::Keep,
        _ => noise_free::kind(row),
    }
}

pub(super) fn summary<'a>(rows: impl Iterator<Item = &'a Row>, locale: Locale) -> String {
    let mut counts = [0usize; 4];
    for row in rows {
        if let Some(action) = action(row) {
            counts[action as usize] += 1;
        } else if kind(row) != Kind::Transparent {
            break;
        }
    }
    [
        (Action::Read, "read", "reads", "读取"),
        (Action::Search, "search", "searches", "搜索"),
        (Action::Command, "command", "commands", "命令"),
        (Action::Edit, "edit", "edits", "编辑"),
    ]
    .into_iter()
    .filter_map(|(action, one, many, zh)| {
        let n = counts[action as usize];
        match (n, locale) {
            (0, _) => None,
            (1, Locale::EnUs) => Some(format!("1 {one}")),
            (_, Locale::EnUs) => Some(format!("{n} {many}")),
            (_, Locale::ZhCn) => Some(format!("{zh} {n} 次")),
        }
    })
    .collect::<Vec<_>>()
    .join(" · ")
}

pub(super) fn padding(row: &Row) -> f32 {
    match row {
        Row::UserInput { .. } | Row::AssistantText { .. } => 12.,
        Row::ToolCall { .. } => 4.,
        _ => 8.,
    }
}

/// Failed calls and read-before-write guards already have dedicated badges.
pub(super) fn status_chip(row_id: u64, status: &str) -> Option<AnyElement> {
    let text = match status {
        "running" => label("Running", "运行中"),
        "inputStreaming" => label("Preparing", "准备中"),
        "pendingApproval" => label("Awaiting approval", "等待审批"),
        "cancelled" => label("Cancelled", "已取消"),
        _ => return None,
    };
    Some(
        div()
            .flex()
            .flex_none()
            .gap_1()
            .items_center()
            .text_size(px(ui_size(12.)))
            .text_color(rgb(MUTED))
            .when(matches!(status, "running" | "inputStreaming"), |el| {
                el.child(
                    Spinner::new(("activity-spinner", row_id as usize))
                        .style(SpinnerStyle::Ring)
                        .size(IconSize::Sm),
                )
            })
            .child(text)
            .into_any_element(),
    )
}
