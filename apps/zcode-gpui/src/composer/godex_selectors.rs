//! Text-only triggers for desktop preview. Ely owns menu placement, focus
//! transfer and keyboard navigation just as for its standard dropdowns.
use super::{EffectiveConfig, Menu, ModelOption};
use crate::shared::{
    theme::{HOVER, MUTED, TEXT, WARNING, ui_size},
    theme_colors::color as rgb,
};
use ely_gpui_component::{
    menus::menu_under,
    primitives::{FocusRing, Tooltip},
};
use gpui::{
    AnyElement, App, IntoElement, MouseButton, RenderOnce, Role, Window, div, prelude::*, px,
    transparent_black,
};

fn mode_color(mode: &str) -> u32 {
    if mode == "yolo" { WARNING } else { TEXT }
}

fn model_text(config: &EffectiveConfig, models: &[ModelOption]) -> String {
    models
        .iter()
        .find(|model| model.provider == config.provider && model.model == config.model)
        .map(|model| model.name.clone())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| {
            if config.model.is_empty() && config.model_label.is_empty() {
                crate::shared::i18n::label("Select model", "选择模型").into()
            } else if config.model.is_empty() {
                config.model_display()
            } else {
                config.model.clone()
            }
        })
}

#[derive(IntoElement)]
struct LabelMenu {
    id: &'static str,
    text: String,
    color: u32,
    menu: Menu,
}

impl RenderOnce for LabelMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let trigger = div()
            .id((gpui::ElementId::from(self.id), "button"))
            .role(Role::Button)
            .aria_label(self.text.clone())
            .tab_index(0)
            .focus_ring(cx)
            .flex()
            .items_center()
            .max_w(px(180.))
            .h(px(28.))
            .px_0p5()
            .rounded_md()
            .border_1()
            .border_color(transparent_black())
            .text_size(px(ui_size(13.)))
            .text_color(rgb(self.color))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(HOVER)))
            .tooltip(Tooltip::text(self.text.clone()))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .child(div().min_w_0().truncate().child(self.text));
        menu_under(
            self.id.into(),
            &self.menu,
            |click| {
                trigger
                    .on_click(move |event, window, cx| click(event, window, cx))
                    .into_any_element()
            },
            window,
            cx,
        )
    }
}

pub(super) fn model(config: &EffectiveConfig, models: &[ModelOption], menu: Menu) -> AnyElement {
    model_trigger("model-menu", model_text(config, models), menu)
}

pub(super) fn model_trigger(id: &'static str, text: String, menu: Menu) -> AnyElement {
    LabelMenu {
        id,
        text,
        color: TEXT,
        menu,
    }
    .into_any_element()
}

pub(super) fn thought(config: &EffectiveConfig, menu: Menu) -> AnyElement {
    effort_trigger("thought-menu", config.thought_display(), menu)
}

pub(super) fn effort_trigger(id: &'static str, text: String, menu: Menu) -> AnyElement {
    LabelMenu {
        id,
        text,
        color: MUTED,
        menu,
    }
    .into_any_element()
}

pub(super) fn mode(config: &EffectiveConfig, menu: Menu) -> AnyElement {
    LabelMenu {
        id: "mode-menu",
        text: super::mode_label(&config.mode).to_owned(),
        color: mode_color(&config.mode),
        menu,
    }
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_model_prompts_selection() {
        assert_eq!(
            model_text(&EffectiveConfig::default(), &[]),
            crate::shared::i18n::label("Select model", "选择模型")
        );
    }

    #[test]
    fn preview_shows_only_the_selected_model_name_and_separate_effort() {
        let models = ["custom", "other"].map(|provider| {
            ModelOption::from_value(&json!({
                "value": format!("{provider}/example"),
                "name": "Example",
                "modelProviderName": "Provider",
                "modelThoughtLevels": ["low", "high"]
            }))
            .unwrap()
        });
        let mut config = EffectiveConfig {
            provider: "custom".into(),
            model: "example".into(),
            thought: "high".into(),
            ..Default::default()
        };
        assert_eq!(config.trigger_display(&models), "Provider/Example");
        assert_eq!(model_text(&config, &models), "Example");
        assert_eq!(config.thought_display(), "High");
        config.model = "retired".into();
        assert_eq!(model_text(&config, &models), "retired");
    }

    #[test]
    fn only_full_access_gets_the_warning_color() {
        assert_eq!(mode_color("yolo"), WARNING);
        for mode in ["build", "edit", "guarded", "plan", "unknown", ""] {
            assert_eq!(mode_color(mode), TEXT);
        }
    }
}
