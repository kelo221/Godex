use super::root::RootView;
use super::settings_rows::{ControlWidth, settings_card, settings_row};
use crate::shared::i18n::label;
use crate::shared::preferences::{PreferenceChange, Preferences};
use ely_gpui_component::forms::Switch;
use gpui::{AnyElement, Context, div, prelude::*};

impl RootView {
    pub(super) fn memory_settings(
        &self,
        enabled: bool,
        blocked: bool,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let switch = div().child(
            Switch::new("settings-memory-enabled", enabled)
                .disabled(blocked)
                .on_change(|enabled, _, cx| {
                    Preferences::enqueue(PreferenceChange::MemoryEnabled(enabled), cx)
                }),
        );
        #[cfg(test)]
        let switch = crate::app::test_support::track_children(
            switch,
            vec!["settings-memory-enabled".into()],
        );
        let (title, hint) = if cfg!(feature = "godex-preview") {
            (
                label("GCode memory", "GCode 记忆"),
                label(
                    "Use GCode memory for new or resumed chats. This setting does not affect Codex imports.",
                    "在新建或恢复的对话中使用 GCode 记忆。此设置不影响 Codex 导入。",
                ),
            )
        } else {
            (
                label("Enable Memory", "启用记忆"),
                label(
                    "Allows configured CLI memory for newly materialized or resumed sessions. This does not reconfigure an active runtime; CLI memory policy still applies.",
                    "允许新建或恢复的会话使用已配置的 CLI 记忆。不会重新配置运行中的会话；仍受 CLI 记忆策略控制。",
                ),
            )
        };
        let legacy = settings_card([settings_row(
            title,
            Some(hint.into()),
            switch,
            ControlWidth::Default,
        )]);
        #[cfg(all(feature = "godex-preview", not(target_os = "android")))]
        let legacy = div()
            .flex()
            .flex_col()
            .gap_4()
            .when(self.desktop_tools(_cx), |el| {
                el.child(self.memory_card(_cx))
            })
            .child(legacy);
        legacy.into_any_element()
    }
}
