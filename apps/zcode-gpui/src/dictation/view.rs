//! The composer's mic button and live-transcript strip (DICTATION.md).

use super::transcript::with_separator;
use super::{Applied, Phase, worker};
use crate::app::root::RootView;
use crate::shared::i18n::label;
use crate::shared::theme::{CARD_HOVER, DANGER, MUTED, TEXT, icon, ui_size};
use crate::shared::theme_colors::color as rgb;
use ely_gpui_component::buttons::{Button, ButtonVariant};
use ely_gpui_component::primitives::IconName;
use futures::StreamExt;
use gpui::{
    AnyElement, ClickEvent, Context, CursorStyle, IntoElement, ParentElement, Styled, div,
    prelude::*, px,
};
use std::time::Instant;

/// The strip shows only the end of longer live text.
const STRIP_CHARS: usize = 240;

fn tail(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let rest: String = text.chars().skip(count - max).collect();
    format!("…{rest}")
}

impl RootView {
    /// Mic button for the composer row; `None` on the phone or without Hex.
    pub(crate) fn dictation_button(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.dictation.phase != Phase::Idle;
        if !self.desktop_tools(cx) || !(active || self.dictation.hex_present(Instant::now())) {
            return None;
        }
        let (glyph, color) = match self.dictation.phase {
            Phase::Listening(_) => (IconName::Square, DANGER),
            Phase::Idle | Phase::Transcribing(_) => (IconName::Mic, MUTED),
        };
        Some(
            div()
                .id("dictation-btn")
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor(CursorStyle::PointingHand)
                .hover(|s| s.bg(rgb(CARD_HOVER)))
                .child(icon(glyph, 13., color))
                .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                    this.toggle_dictation(cx);
                }))
                .into_any_element(),
        )
    }

    /// "Listening…" plus the live transcript, above the composer.
    pub(crate) fn dictation_strip(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (status, live) = match &self.dictation.phase {
            Phase::Idle => return None,
            Phase::Listening(live) => (label("Listening…", "正在聆听…"), live),
            Phase::Transcribing(live) => (label("Transcribing…", "正在转写…"), live),
        };
        let live = tail(live, STRIP_CHARS);
        let cancel = Button::new("dictation-cancel", label("Cancel", "取消"))
            .variant(ButtonVariant::Ghost)
            .on_click(cx.listener(|this, _, _, cx| {
                this.dictation.cancel();
                cx.notify();
            }));
        Some(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .pb_1()
                .text_size(px(ui_size(12.)))
                .child(div().flex_none().text_color(rgb(DANGER)).child("●"))
                .child(div().flex_none().text_color(rgb(MUTED)).child(status))
                .child(div().flex_1().min_w_0().text_color(rgb(TEXT)).child(live))
                .child(div().flex_none().child(cancel))
                .into_any_element(),
        )
    }

    pub(crate) fn toggle_dictation(&mut self, cx: &mut Context<Self>) {
        match self.dictation.phase {
            Phase::Idle => self.start_dictation(cx),
            Phase::Listening(_) => self.dictation.stop(),
            Phase::Transcribing(_) => {}
        }
        cx.notify();
    }

    fn start_dictation(&mut self, cx: &mut Context<Self>) {
        let (updates, mut inbox) = futures::channel::mpsc::unbounded();
        let generation = self.dictation.begin(worker::spawn(updates));
        cx.spawn(async move |this, cx| {
            while let Some(update) = inbox.next().await {
                let applied =
                    this.update(cx, |this, cx| this.apply_dictation(generation, update, cx));
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn apply_dictation(&mut self, generation: u64, update: worker::Update, cx: &mut Context<Self>) {
        match self.dictation.apply(generation, update) {
            Applied::Insert(text) => {
                // The draft may have changed while the user talked: insert at
                // the caret as it is now, never over the whole text.
                let composer = self.state.read(cx).composer.clone();
                composer.update(cx, |c, cx| {
                    let start = c.selection().map_or(c.caret, |range| range.start);
                    let text = with_separator(c.text()[..start].chars().next_back(), &text);
                    c.insert_at_caret(&text, cx);
                });
            }
            Applied::Error(message) => self.state.update(cx, |state, _| state.push_error(message)),
            Applied::Nothing => {}
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::tail;

    #[test]
    fn long_live_text_keeps_its_end() {
        assert_eq!(tail("short", 10), "short");
        assert_eq!(tail("abcdef", 3), "…def");
        assert_eq!(tail("ééé", 2), "…éé");
    }
}
