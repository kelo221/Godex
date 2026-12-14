//! Settings › Code search (PARITY.md "Built-in fff code search"): the agent's
//! own FindFiles/SearchCode tools backed by an in-memory fff index. Desktop
//! only; the phone build hides the section.

use crate::app::settings_rows::{ControlWidth, settings_card, settings_row};
use crate::shared::i18n::label;
use crate::shared::preferences::{PreferenceChange, Preferences};
use crate::shared::settings::AppSettings;
use ely_gpui_component::forms::Switch;
use gpui::{AnyElement, IntoElement, div, prelude::*};

pub(crate) fn code_search_pane(settings: &AppSettings, blocked: bool) -> AnyElement {
    let switch = div().child(
        Switch::new("settings-code-search-enabled", settings.code_search())
            .disabled(blocked)
            .on_change(|enabled, _, cx| {
                Preferences::enqueue(PreferenceChange::CodeSearch(enabled), cx)
            }),
    );
    #[cfg(test)]
    let switch = crate::app::test_support::track_children(
        switch,
        vec!["settings-code-search-enabled".into()],
    );
    settings_card([settings_row(
        label("Fast code search", "快速代码搜索"),
        Some(label(
            "FindFiles and SearchCode use an in-memory FFF index of the project. Start a new Codex chat after enabling search. The index opens on first use and closes after a minute of inactivity.",
            "FindFiles 和 SearchCode 使用 FFF 项目内存索引。启用后请新建 Codex 对话。索引首次搜索时打开，空闲一分钟后关闭。",
        ).into()),
        switch,
        ControlWidth::Default,
    )])
    .into_any_element()
}
