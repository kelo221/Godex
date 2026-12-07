//! `gpui_settings.json` `gpuiStorageRetention`: how long idle subagent transcripts and idle
//! tasks are kept before the startup cleanup purges them
//! (docs/superpowers/specs/2026-12-07-storage-retention-and-compaction.md §2.1).
//! GPUI owns the preference; the CLI only receives the effective values as arguments.

use crate::shared::settings::AppSettings;
use serde_json::{Map, Value};

/// One retention rule: purge after this many idle days, or never.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RetentionDays {
    Days(u32),
    Off,
}

impl RetentionDays {
    /// The persisted form and the CLI argument (`14` | `off`).
    pub(crate) fn as_arg(self) -> String {
        match self {
            Self::Days(days) => days.to_string(),
            Self::Off => "off".into(),
        }
    }

    fn parse(value: &Value, choices: &[RetentionDays]) -> Option<Self> {
        let parsed = match value {
            Value::String(text) if text == "off" => Self::Off,
            Value::String(text) => Self::Days(text.parse().ok()?),
            Value::Number(number) => Self::Days(u32::try_from(number.as_u64()?).ok()?),
            _ => return None,
        };
        choices.contains(&parsed).then_some(parsed)
    }
}

pub(crate) const SUBAGENT_CHOICES: [RetentionDays; 5] = [
    RetentionDays::Days(7),
    RetentionDays::Days(14),
    RetentionDays::Days(30),
    RetentionDays::Days(90),
    RetentionDays::Off,
];
pub(crate) const TASK_CHOICES: [RetentionDays; 5] = [
    RetentionDays::Days(30),
    RetentionDays::Days(90),
    RetentionDays::Days(180),
    RetentionDays::Days(365),
    RetentionDays::Off,
];

/// Both rules of the retention policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RetentionPolicy {
    pub subagent: RetentionDays,
    pub task: RetentionDays,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            subagent: RetentionDays::Days(14),
            task: RetentionDays::Days(90),
        }
    }
}

impl RetentionPolicy {
    /// Both rules Off disables automatic cleanup entirely.
    pub(crate) fn is_off(&self) -> bool {
        self.subagent == RetentionDays::Off && self.task == RetentionDays::Off
    }

    pub(crate) fn is_valid(&self) -> bool {
        SUBAGENT_CHOICES.contains(&self.subagent) && TASK_CHOICES.contains(&self.task)
    }

    /// `storage-maintenance retention` arguments for this policy.
    pub(crate) fn cli_args(&self) -> Vec<String> {
        vec![
            "--subagent-days".into(),
            self.subagent.as_arg(),
            "--task-days".into(),
            self.task.as_arg(),
        ]
    }

    fn to_json(self) -> Value {
        let mut map = Map::new();
        map.insert("subagentDays".into(), Value::from(self.subagent.as_arg()));
        map.insert("taskDays".into(), Value::from(self.task.as_arg()));
        Value::Object(map)
    }
}

impl AppSettings {
    /// Missing, malformed or unknown values fall back to the default of that rule, so a
    /// hand-edited file can never turn cleanup into something the Settings pane cannot show.
    pub(crate) fn storage_retention(&self) -> RetentionPolicy {
        let defaults = RetentionPolicy::default();
        let saved = self.gpui_storage_retention.as_ref();
        let field = |key: &str, choices: &[RetentionDays], fallback| {
            saved
                .and_then(|value| value.get(key))
                .and_then(|value| RetentionDays::parse(value, choices))
                .unwrap_or(fallback)
        };
        RetentionPolicy {
            subagent: field("subagentDays", &SUBAGENT_CHOICES, defaults.subagent),
            task: field("taskDays", &TASK_CHOICES, defaults.task),
        }
    }

    pub(crate) fn set_storage_retention(&mut self, policy: RetentionPolicy) {
        self.gpui_storage_retention = Some(policy.to_json());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_settings_file(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "zcode_gpui_storage_retention_{tag}_{}_{}",
            std::process::id(),
            uuid::Uuid::now_v7()
        ));
        let file = dir.join("setting.json");
        (dir, file)
    }

    #[test]
    fn defaults_are_fourteen_and_ninety_days() {
        let policy = AppSettings::default().storage_retention();
        assert_eq!(policy, RetentionPolicy::default());
        assert_eq!(
            policy.cli_args(),
            ["--subagent-days", "14", "--task-days", "90"]
        );
        assert!(!policy.is_off());
    }

    #[test]
    fn unknown_or_malformed_values_fall_back_per_rule() {
        let settings = AppSettings {
            gpui_storage_retention: Some(serde_json::json!({
                "subagentDays": "off",
                "taskDays": "21"
            })),
            ..Default::default()
        };
        let policy = settings.storage_retention();
        assert_eq!(policy.subagent, RetentionDays::Off);
        assert_eq!(policy.task, RetentionDays::Days(90));

        let numeric = AppSettings {
            gpui_storage_retention: Some(serde_json::json!({ "subagentDays": 30, "taskDays": [] })),
            ..Default::default()
        };
        assert_eq!(
            numeric.storage_retention(),
            RetentionPolicy {
                subagent: RetentionDays::Days(30),
                task: RetentionDays::Days(90)
            }
        );
    }

    #[test]
    fn both_off_disables_cleanup() {
        let policy = RetentionPolicy {
            subagent: RetentionDays::Off,
            task: RetentionDays::Off,
        };
        assert!(policy.is_off());
        assert_eq!(
            policy.cli_args(),
            ["--subagent-days", "off", "--task-days", "off"]
        );
    }

    #[test]
    fn round_trips_through_the_gpui_file_only() {
        let (dir, file) = temp_settings_file("roundtrip");
        let policy = RetentionPolicy {
            subagent: RetentionDays::Days(7),
            task: RetentionDays::Off,
        };
        crate::shared::preferences::persist_change(
            &file,
            || true,
            crate::shared::preferences::PreferenceChange::StorageRetention(policy),
        )
        .expect("GPUI-only fields save while the desktop runs");
        assert!(!file.exists(), "setting.json must stay untouched");
        let own =
            std::fs::read_to_string(crate::shared::settings::gpui_settings_path(&file)).unwrap();
        assert!(own.contains(r#""gpuiStorageRetention""#), "{own}");
        let loaded = crate::shared::settings::load_settings_from_path(&file);
        assert_eq!(loaded.storage_retention(), policy);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_malformed_entry_does_not_break_the_preferences_file() {
        let (dir, file) = temp_settings_file("malformed");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            crate::shared::settings::gpui_settings_path(&file),
            r#"{"gpuiStorageRetention":"nonsense","gpuiNoiseFree":false}"#,
        )
        .unwrap();
        let strict = crate::shared::settings::read_settings_strict(&file).unwrap();
        assert_eq!(strict.gpui_noise_free, Some(false));
        assert_eq!(strict.storage_retention(), RetentionPolicy::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_listed_choices_validate() {
        use crate::shared::preferences::PreferenceChange;
        let settings = AppSettings::default();
        let bad = PreferenceChange::StorageRetention(RetentionPolicy {
            subagent: RetentionDays::Days(3),
            task: RetentionDays::Days(90),
        });
        assert!(bad.validate(&settings).is_err());
        let good = PreferenceChange::StorageRetention(RetentionPolicy::default());
        assert!(good.validate(&settings).is_ok());
    }
}
