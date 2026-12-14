//! Settings › General "While the agent works" (COMPOSER_PARITY.md "Follow-up delivery
//! preference"): the GPUI-only `gpuiFollowupMode` written into running sessions.

use crate::app::settings_rows::{ControlWidth, settings_card, settings_row};
use crate::shared::i18n::label;
use crate::shared::preferences::{PreferenceChange, Preferences};
use crate::shared::settings::AppSettings;
use ely_gpui_component::forms::{Choice, Select};
use gpui::{AnyElement, IntoElement, div, prelude::*};

pub(crate) fn followup_card(settings: &AppSettings, blocked: bool) -> AnyElement {
    let select = div().w_full().child(
        Select::new(
            "settings-followup-mode",
            [
                Choice::new("guide", label("Steer", "引导")),
                Choice::new("queue", label("Queue", "排队")),
            ],
        )
        .selected(settings.followup_mode().to_owned())
        .disabled(blocked)
        .on_change(|value, _, cx| {
            Preferences::enqueue(PreferenceChange::FollowupMode(value.to_string()), cx)
        }),
    );
    #[cfg(test)]
    let select =
        crate::app::test_support::track_children(select, vec!["settings-followup-mode".into()]);
    settings_card([settings_row(
        label("While the agent works", "Agent 运行时发送的消息"),
        Some(label(
            "Steer: Enter hands your message to the agent after its current tool calls finish, without stopping it; Ctrl+Enter queues it for the next turn. Messages with attachments, or sent when no tool call follows, wait for the next turn. Queue: Enter waits for the turn to end; Ctrl+Enter stops the agent and sends now. Applies to running sessions.",
            "引导：按 Enter 后，消息会在当前工具调用结束后交给 Agent，不会中断它；Ctrl+Enter 排到下一轮。带附件的消息，或之后没有工具调用时，会等到下一轮。排队：按 Enter 等本轮结束；Ctrl+Enter 中断 Agent 并立即发送。对运行中的会话生效。",
        ).into()),
        select,
        ControlWidth::Default,
    )])
    .into_any_element()
}
