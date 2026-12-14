//! `gpui_settings.json` `gpuiVoice`: the GPUI-only voice preferences (VOICE.md).

use serde::{Deserialize, Serialize};

pub const DEFAULT_VOICE: &str = "phonon-en-default";
pub const SPEED_RANGE: std::ops::RangeInclusive<f32> = 0.5..=2.0;
pub const VOLUME_RANGE: std::ops::RangeInclusive<f32> = 0.0..=1.0;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceSettings {
    pub enabled: bool,
    pub voice: String,
    pub speed: f32,
    pub volume: f32,
    pub only_when_unfocused: bool,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            voice: DEFAULT_VOICE.into(),
            speed: 1.0,
            volume: 0.8,
            only_when_unfocused: false,
        }
    }
}

impl VoiceSettings {
    pub fn validate(&self) -> Result<(), String> {
        if !self.speed.is_finite() || !SPEED_RANGE.contains(&self.speed) {
            return Err("Voice speed must be between 0.5 and 2".into());
        }
        if !self.volume.is_finite() || !VOLUME_RANGE.contains(&self.volume) {
            return Err("Voice volume must be between 0 and 1".into());
        }
        if self.voice != DEFAULT_VOICE {
            return Err("Unknown voice".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_off_and_valid() {
        let settings = VoiceSettings::default();
        assert!(!settings.enabled);
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn partial_json_fills_defaults() {
        let settings: VoiceSettings = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert!(settings.enabled);
        assert_eq!(settings.voice, DEFAULT_VOICE);
        assert_eq!(
            serde_json::to_value(&settings).unwrap()["onlyWhenUnfocused"],
            serde_json::json!(false)
        );
    }

    #[test]
    fn rejects_out_of_range_and_foreign_voices() {
        let base = VoiceSettings::default();
        assert!(
            VoiceSettings {
                speed: 3.0,
                ..base.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            VoiceSettings {
                volume: -0.1,
                ..base.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            VoiceSettings {
                voice: "jf_alpha".into(),
                ..base.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            VoiceSettings {
                voice: "a/../x".into(),
                ..base
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn only_the_phonon_english_default_is_valid() {
        assert_eq!(DEFAULT_VOICE, "phonon-en-default");
        for id in ["af_sky", "bm_george", "another_voice", ""] {
            let settings = VoiceSettings {
                voice: id.into(),
                ..VoiceSettings::default()
            };
            assert!(settings.validate().is_err(), "{id}");
        }
    }
}
