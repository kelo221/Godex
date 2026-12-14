//! GPUI-only `gpuiFollowupMode` (COMPOSER_PARITY.md "Follow-up delivery preference"):
//! the default `config.followupMode` GPUI writes into sessions. The session config
//! stays the source of truth; this is only its default writer.

use crate::shared::settings::AppSettings;

/// Values the CLI accepts for `setFollowupMode`; anything else means the default `guide`.
pub(crate) const FOLLOWUP_MODES: [&str; 2] = ["guide", "queue"];

pub(crate) fn parse_followup_mode(value: Option<&str>) -> &'static str {
    value
        .and_then(|v| FOLLOWUP_MODES.iter().find(|m| **m == v))
        .copied()
        .unwrap_or("guide")
}

impl AppSettings {
    pub(crate) fn followup_mode(&self) -> &'static str {
        parse_followup_mode(self.gpui_followup_mode.as_deref())
    }
}

/// The committed preference; uncommitted or failed edits never reach sessions.
pub(crate) fn preferred_followup_mode(cx: &gpui::App) -> &'static str {
    cx.try_global::<crate::shared::preferences::PreferenceOwner>()
        .map_or("guide", |owner| owner.0.read(cx).snapshot.followup_mode())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_or_missing_modes_mean_guide() {
        assert_eq!(parse_followup_mode(Some("queue")), "queue");
        assert_eq!(parse_followup_mode(Some("guide")), "guide");
        assert_eq!(parse_followup_mode(Some("startNow")), "guide");
        assert_eq!(parse_followup_mode(None), "guide");
    }

    #[test]
    fn the_gpui_key_round_trips() {
        let settings: AppSettings =
            serde_json::from_str(r#"{"gpuiFollowupMode":"queue"}"#).unwrap();
        assert_eq!(settings.followup_mode(), "queue");
        assert_eq!(AppSettings::default().followup_mode(), "guide");
    }
}
