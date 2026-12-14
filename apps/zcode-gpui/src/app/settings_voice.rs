//! Settings › Voice (VOICE.md): agents speak to the user on this PC. Desktop
//! only; the phone build hides the section.

use crate::app::root::RootView;
use crate::app::settings_rows::{ControlWidth, settings_card, settings_row};
use crate::shared::i18n::label;
use crate::shared::preferences::{PreferenceChange, Preferences};
use crate::shared::settings::AppSettings;
use crate::shared::theme::active_theme;
use crate::shared::voice_settings::VoiceSettings;
use crate::voice::VoiceStatus;
use ely_gpui_component::buttons::Button;
use ely_gpui_component::forms::{Slider, Switch};
use gpui::{AnyElement, App, Context, IntoElement, SharedString, div, prelude::*};

const TEST_LINE: &str = "Hi, this is how your agents will sound when they need you.";

pub(crate) fn status_text(status: &VoiceStatus) -> String {
    match status {
        VoiceStatus::NotStarted => label(
            "Not started (starts on first use)",
            "未启动（首次使用时启动）",
        )
        .into(),
        VoiceStatus::Loading => label("Loading voice model…", "正在加载语音模型…").into(),
        VoiceStatus::Downloading { percent, .. } => format!(
            "{} {percent}%",
            label("Downloading Phonon model", "正在下载 Phonon 模型")
        ),
        VoiceStatus::Ready => label("Ready", "就绪").into(),
        VoiceStatus::Failed { message, .. } => format!("{} {message}", label("Error:", "错误：")),
    }
}

fn save(voice: VoiceSettings, cx: &mut App) {
    Preferences::enqueue(PreferenceChange::Voice(voice), cx);
}

impl RootView {
    pub(crate) fn voice_pane(
        &mut self,
        settings: &AppSettings,
        blocked: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = active_theme();
        let voice = settings.gpui_voice.clone().unwrap_or_default();
        let state = self.state.clone();
        let service = state.read(cx).voice.as_ref();
        let status: SharedString = service
            .map(|s| status_text(&s.status))
            .unwrap_or_else(|| label("Unavailable on this device", "此设备不可用").into())
            .into();

        let enabled = {
            let (voice, state) = (voice.clone(), state.clone());
            Switch::new("settings-voice-enabled", voice.enabled)
                .disabled(blocked)
                .on_change(move |enabled, _, cx| {
                    if !enabled {
                        state.update(cx, |s, _| s.voice_stop());
                    }
                    save(
                        VoiceSettings {
                            enabled,
                            ..voice.clone()
                        },
                        cx,
                    );
                })
        };
        let speed = {
            let voice = voice.clone();
            Slider::new("settings-voice-speed", f64::from(voice.speed))
                .range(0.5, 2.0)
                .step(0.1)
                .disabled(blocked)
                .on_change(move |value, _, cx| {
                    let speed = ((value * 10.0).round() / 10.0) as f32;
                    save(
                        VoiceSettings {
                            speed,
                            ..voice.clone()
                        },
                        cx,
                    )
                })
        };
        let volume = {
            let voice = voice.clone();
            Slider::new("settings-voice-volume", f64::from(voice.volume))
                .range(0.0, 1.0)
                .step(0.05)
                .disabled(blocked)
                .on_change(move |value, _, cx| {
                    let volume = ((value * 20.0).round() / 20.0) as f32;
                    save(
                        VoiceSettings {
                            volume,
                            ..voice.clone()
                        },
                        cx,
                    )
                })
        };
        let unfocused = {
            let voice = voice.clone();
            Switch::new("settings-voice-unfocused", voice.only_when_unfocused)
                .disabled(blocked)
                .on_change(move |only_when_unfocused, _, cx| {
                    save(
                        VoiceSettings {
                            only_when_unfocused,
                            ..voice.clone()
                        },
                        cx,
                    )
                })
        };
        let test = {
            let (voice, state) = (voice.clone(), state.clone());
            Button::new("settings-voice-test", label("Test voice", "试听"))
                .disabled(service.is_none())
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| {
                        let _ = s.voice_say(TEST_LINE, &voice, cx);
                        cx.notify();
                    });
                })
        };
        let column = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(settings_card([
                settings_row(
                    label("Let agents speak", "允许智能体语音提醒"),
                    Some(label(
                        "The main agent gets a Speak tool for when it needs you, finishes a task or has a plan ready. Applies to sessions started or resumed after turning it on.",
                        "主智能体获得 Speak 工具，用于需要你处理、完成任务或计划就绪时。开启后对新建或恢复的会话生效。",
                    ).into()),
                    div().child(enabled),
                    ControlWidth::Default,
                ),
                settings_row(
                    label("Only when Godex isn't focused", "仅在 Godex 未聚焦时"),
                    Some(label(
                        "Stay silent while you are looking at the Godex window.",
                        "当你正在查看 Godex 窗口时保持安静。",
                    ).into()),
                    div().child(unfocused),
                    ControlWidth::Default,
                ),
            ]))
            .child(settings_card([
                settings_row(
                    label("Voice", "声音"),
                    None,
                    div().child(label("Phonon English (default)", "Phonon 英语（默认）")),
                    ControlWidth::Default,
                ),
                settings_row(
                    label("Speed", "语速"),
                    Some(format!("{:.1}×", voice.speed).into()),
                    div().w_full().child(speed),
                    ControlWidth::Wide,
                ),
                settings_row(
                    label("Volume", "音量"),
                    Some(format!("{:.0}%", voice.volume * 100.0).into()),
                    div().w_full().child(volume),
                    ControlWidth::Wide,
                ),
                settings_row(
                    label("Engine", "引擎"),
                    Some(status),
                    div().child(test),
                    ControlWidth::Wide,
                ),
            ]))
            .child(div().text_color(theme.subtle).child(label(
                "The Phonon 31M English Q8 model downloads on first use and is cached for offline use. Speech is generated and played only on this PC, never on a paired phone.",
                "首次使用时会下载 Phonon 31M 英语 Q8 模型并缓存，之后可离线使用。语音只在这台电脑上生成和播放，不会在已配对的手机上播放。",
            )));
        #[cfg(test)]
        let column = crate::app::test_support::track_children(
            column,
            vec![
                "settings-voice-toggles".into(),
                "settings-voice-engine".into(),
                "settings-voice-note".into(),
            ],
        );
        column.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_progress_and_worker_errors_are_visible() {
        let progress = status_text(&VoiceStatus::Downloading {
            file: "phonon.gguf".into(),
            percent: 42,
        });
        assert!(progress.contains("42%"));
        let error = status_text(&VoiceStatus::Failed {
            code: "model_load".into(),
            message: "Invalid model".into(),
        });
        assert!(error.contains("Invalid model"));
    }
}
