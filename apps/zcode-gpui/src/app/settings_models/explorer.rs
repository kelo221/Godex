use super::*;
use crate::app::settings_rows::{ControlWidth, settings_card, settings_row};

impl RootView {
    pub(super) fn explorer_card(&self, _cx: &mut Context<Self>) -> AnyElement {
        settings_card(vec![settings_row(
            label("Explorer model", "探索智能体模型"),
            Some(label(
                "Choose Explore in Subagents. Antigravity checks the saved model automatically. Each Codex explorer requires approval. Missing or unavailable selections disable exploration.",
                "请在子智能体中设置 Explore。Antigravity 会自动验证已保存的模型。每个 Codex 探索任务均须单独批准。未设置或模型不可用时禁止探索。",
            ).into()),
            div().child(label("Subagents → Explore", "子智能体 → Explore")),
            ControlWidth::Wide,
        )]).into_any_element()
    }
}
