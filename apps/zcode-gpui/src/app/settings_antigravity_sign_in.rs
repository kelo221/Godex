//! Google sign-in link panel of an Antigravity account row
//! (PROVIDER_SETTINGS.md › Antigravity accounts).

use crate::app::root::RootView;
use crate::app::settings_antigravity_form::{note, target};
use crate::provider_settings::antigravity::{SignIn, valid_callback};
use crate::shared::i18n::label;
use crate::shared::theme::{MONO_FONT, active_theme, font_size_sm};
use ely_gpui_component::buttons::{Button, ButtonVariant};
use ely_gpui_component::forms::Input;
use ely_gpui_component::theme::ControlSize;
use gpui::{AnyElement, ClipboardItem, Context, IntoElement, div, prelude::*, px};

impl RootView {
    pub(crate) fn render_antigravity_sign_in(
        &mut self,
        sign_in: &SignIn,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = active_theme();
        let cancel = target(
            "antigravity-signin-cancel",
            Button::new("antigravity-signin-cancel", label("Cancel", "取消"))
                .variant(ButtonVariant::Ghost)
                .size(ControlSize::Sm)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.state
                        .update(cx, |s, cx| s.cancel_antigravity_sign_in(cx))
                })),
        );
        let panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .bg(theme.surface_hover);
        let Some(url) = sign_in.url.clone() else {
            return panel
                .child(note(label("Starting agy…", "正在启动 agy…"), theme.subtle))
                .child(cancel)
                .into_any_element();
        };
        let Some(form) = self.settings.antigravity_form.as_ref() else {
            return div().into_any_element();
        };
        let callback = form.callback.read(cx).text().to_owned();
        let open_url = url.clone();
        let copy_url = url.clone();
        panel
            .child(note(
                label(
                    "agy opened Google sign-in in your browser. If it did not, open or copy this link:",
                    "agy 已在浏览器中打开 Google 登录。如未打开，请打开或复制此链接：",
                ),
                theme.foreground,
            ))
            .child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(font_size_sm()))
                    .text_color(theme.subtle)
                    .truncate()
                    .child(url),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(target(
                        "antigravity-signin-open",
                        Button::new("antigravity-signin-open", label("Open", "打开"))
                            .size(ControlSize::Sm)
                            .on_click(move |_, _, cx| cx.open_url(&open_url)),
                    ))
                    .child(target(
                        "antigravity-signin-copy",
                        Button::new("antigravity-signin-copy", label("Copy link", "复制链接"))
                            .variant(ButtonVariant::Outline)
                            .size(ControlSize::Sm)
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_url.clone()))
                            }),
                    )),
            )
            .child(note(
                label(
                    "Signing in on another device? Paste the address the browser ends on (http://127.0.0.1:…) here:",
                    "在其它设备上登录？把浏览器最后停留的地址（http://127.0.0.1:…）粘贴到这里：",
                ),
                theme.subtle,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(target(
                        "antigravity-signin-callback",
                        Input::new(&form.callback),
                    )))
                    .child(target(
                        "antigravity-signin-finish",
                        Button::new("antigravity-signin-finish", label("Finish", "完成"))
                            .size(ControlSize::Sm)
                            .disabled(busy || !valid_callback(callback.trim()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let callback = callback.clone();
                                this.state
                                    .update(cx, |s, cx| s.complete_antigravity_sign_in(&callback, cx))
                            })),
                    )),
            )
            .child(cancel)
            .into_any_element()
    }
}
