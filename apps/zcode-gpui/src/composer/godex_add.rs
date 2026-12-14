//! Desktop preview composer. Ely owns the popover and focus restoration.
//! Attachment staging and auto-compaction use their original owners.

use crate::app::root::RootView;
use crate::shared::auto_compact_settings::{self, AutoCompactEntry};
use crate::shared::i18n::label;
use crate::shared::theme::UI_FONT;
use ely_gpui_component::buttons::{Button, ButtonVariant, IconButton};
use ely_gpui_component::forms::Switch;
use ely_gpui_component::overlays::Popover;
use ely_gpui_component::primitives::IconName;
use ely_gpui_component::theme::ControlSize;
use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div, px};

impl RootView {
    pub(crate) fn godex_add(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.state.read(cx).native_chat() {
            let agy = self.state.read(cx).uses_agy();
            let root = cx.weak_entity();
            return IconButton::new("composer-add", IconName::Plus)
                .size(ControlSize::Sm)
                .disabled(agy)
                .tooltip(if agy {
                    label("Text only", "仅支持文本")
                } else {
                    label(
                        "Attach images, audio or video (sampled frames and supported audio)",
                        "添加图片、音频或视频（采样帧及支持的音频）",
                    )
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let _ = root.update(cx, |v, cx| v.prompt_attach_files(cx));
                })
                .into_any_element();
        }
        let root = cx.weak_entity();
        let state = self.state.clone();
        let menu = Popover::with_opener(
            "composer-add-popover",
            |toggle| {
                IconButton::new("composer-add", IconName::Plus)
                    .size(ControlSize::Sm)
                    .tooltip(label("Add files and options", "添加文件和更多选项"))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        toggle(window, cx);
                    })
            },
            move |close, _, cx| {
                let dismiss = close.clone();
                let attach =
                    Button::new("composer-attach-files", label("Attach files", "添加文件"))
                        .icon(IconName::Paperclip)
                        .variant(ButtonVariant::Subtle)
                        .full_width()
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            dismiss(window, cx);
                            let _ = root.update(cx, |view, cx| view.prompt_attach_files(cx));
                        });
                let choice = state.read(cx).current_model_choice();
                let compact = auto_compact_settings::model_key(&choice.provider, &choice.model)
                    .map(|key| {
                        let entry = auto_compact_settings::entry(&key, cx);
                        let minutes = entry.minutes;
                        let text = format!(
                            "{} {minutes} {}",
                            label("Auto-compact after", "空闲"),
                            label("min idle", "分钟后自动压缩"),
                        );
                        Switch::new("composer-auto-compact", entry.enabled)
                            .label(text)
                            .on_change(move |enabled, window, cx| {
                                cx.stop_propagation();
                                close(window, cx);
                                auto_compact_settings::save(
                                    key.clone(),
                                    AutoCompactEntry { enabled, minutes },
                                    cx,
                                );
                            })
                    });

                let panel = div()
                    .font_family(UI_FONT)
                    .w(px(240.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(attach)
                    .children(compact);
                #[cfg(test)]
                let panel = crate::app::test_support::track_children(
                    panel,
                    vec![
                        "composer-attach-files".into(),
                        "composer-auto-compact".into(),
                    ],
                );
                panel
            },
        );
        let trigger = div().flex_none().child(menu);
        #[cfg(test)]
        let trigger =
            crate::app::test_support::track_children(trigger, vec!["composer-add".into()]);
        trigger.into_any_element()
    }
}
