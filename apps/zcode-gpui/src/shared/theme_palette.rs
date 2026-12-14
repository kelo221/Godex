//! Godex color tokens. Field names follow Desktop's CSS variables (`--color-<name>`,
//! `packages/ui/src/styles.css`); translucent values keep their alpha so they layer
//! over whatever surface they sit on. Values are the Nosferatu palette (BRANDING.md).

use gpui::{Hsla, Rgba, rgb, rgba};

const BONE: u32 = 0xd2d0cb;
const DUST: u32 = 0x9fa5ad;
const DRIED_BLOOD: u32 = 0xfd7b6a;
const CANDLE_FLAME: u32 = 0xc8a273;
const LANTERN: u32 = 0xf1c760;
const MOSS: u32 = 0xcfdac3;
const MOONLIGHT: u32 = 0x8fa8b4;
const PLAGUE: u32 = 0xb2a5bb;
const DRIED_ROSE: u32 = 0xec933f;
pub(crate) const SELECTION: u32 = 0x353a3e;

/// ANSI slots 0–7 followed by their bright counterparts.
pub const NOSFERATU_ANSI: [u32; 16] = [
    0x121517,
    DRIED_BLOOD,
    MOSS,
    LANTERN,
    PLAGUE,
    DRIED_ROSE,
    MOONLIGHT,
    BONE,
    DUST,
    0xfd998c,
    0xdbe3d2,
    0xf5d586,
    0xc5bbcc,
    0xf1ae6f,
    0xabbec7,
    0xffffff,
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemePalette {
    pub background: Rgba,
    pub sidebar: Rgba,
    /// Windows window frame (`--color-background-win-alt`): Desktop paints the
    /// opaque root surface, sidebar included, with it.
    pub window_frame: Rgba,
    pub panel: Rgba,
    pub card: Rgba,
    pub surface: Rgba,
    pub surface_hover: Rgba,
    pub hover: Rgba,
    pub selected: Rgba,
    pub border: Rgba,
    pub border_hover: Rgba,
    pub input: Rgba,
    pub menu: Rgba,
    pub menu_hover: Rgba,
    /// Also `--color-markdown-inline-code`.
    pub tag: Rgba,
    pub foreground: Rgba,
    pub subtle: Rgba,
    pub subtlest: Rgba,
    pub inverse: Rgba,
    /// Submit button and other brand fills, drawn with `inverse` text.
    pub brand: Rgba,
    /// Selection-style tint (`--color-accent`), not a highlight color.
    pub accent: Rgba,
    pub info: Rgba,
    pub destructive: Rgba,
    pub success: Rgba,
    pub warning: Rgba,
    pub link: Rgba,
    pub reasoning: Rgba,
    pub tool: Rgba,
    pub user: Rgba,
    pub diff_add_bg: Rgba,
    pub diff_del_bg: Rgba,
    pub diff_hunk_bg: Rgba,
    pub selection: Rgba,
}

impl ThemePalette {
    pub fn nosferatu() -> Self {
        let surface = rgba((BONE << 8) | 0x0d);
        let sidebar = rgb(NOSFERATU_ANSI[0]);
        let card = rgb(0x262a2d);
        let background = rgb(0x171a1c);
        let selection = rgb(SELECTION);
        Self {
            background,
            sidebar,
            window_frame: sidebar,
            panel: background,
            card,
            surface,
            surface_hover: rgba((BONE << 8) | 0x1a),
            hover: surface,
            selected: selection,
            border: rgb(0x25282a),
            border_hover: rgb(DUST),
            input: card,
            menu: card,
            menu_hover: selection,
            tag: selection,
            foreground: rgb(BONE),
            subtle: rgb(DUST),
            subtlest: rgb(DUST),
            inverse: background,
            brand: rgb(CANDLE_FLAME),
            accent: selection,
            info: rgb(MOONLIGHT),
            destructive: rgb(DRIED_BLOOD),
            success: rgb(MOSS),
            warning: rgb(DRIED_ROSE),
            link: rgb(MOONLIGHT),
            reasoning: rgb(PLAGUE),
            tool: rgb(LANTERN),
            user: rgb(DRIED_ROSE),
            diff_add_bg: rgba((MOSS << 8) | 0x26),
            diff_del_bg: rgba((DRIED_BLOOD << 8) | 0x26),
            diff_hunk_bg: rgba((PLAGUE << 8) | 0x1f),
            selection,
        }
    }

    /// Ely's semantic palette built from the same tokens, so Ely controls match the
    /// hand-drawn surfaces. Fields without a Desktop counterpart keep Ely's values.
    pub fn ely_palette(&self) -> ely_gpui_component::theme::Palette {
        let mut out = ely_gpui_component::theme::Palette::dark(false);
        let h = |c: Rgba| -> Hsla { c.into() };
        out.bg = h(self.background);
        out.surface = h(self.card);
        out.sunken = h(self.input);
        out.overlay = h(self.menu);
        out.hover = h(self.hover);
        out.active = h(self.selected);
        out.border = h(self.border);
        out.border_strong = h(self.border_hover);
        out.fg = h(self.foreground);
        out.fg_muted = h(self.subtle);
        out.fg_subtle = h(self.subtlest);
        out.fg_disabled = h(self.subtlest);
        // Desktop's primary button is `bg-primary`: the brand fill with inverse text.
        out.accent = h(self.brand);
        out.accent_hover = h(self.brand).opacity(0.8);
        out.on_accent = h(self.inverse);
        out.focus = h(self.border_hover);
        out.link = h(self.link);
        out.selection = h(self.selection);
        out.success = h(self.success);
        out.warning = h(self.warning);
        out.danger = h(self.destructive);
        out.info = h(self.info);
        out.success_subtle = h(self.diff_add_bg);
        out.danger_subtle = h(self.diff_del_bg);
        out.info_subtle = h(self.diff_hunk_bg);
        out.tooltip_bg = h(self.menu);
        out.tooltip_fg = h(self.foreground);
        let hex = |c: u32| -> Hsla { rgb(c).into() };
        out.ansi = NOSFERATU_ANSI.map(hex);
        out.chart = [
            PLAGUE,
            MOONLIGHT,
            MOSS,
            CANDLE_FLAME,
            DRIED_ROSE,
            LANTERN,
            DRIED_BLOOD,
            DUST,
        ]
        .map(hex);
        out.syntax = ely_gpui_component::theme::Syntax {
            keyword: hex(DRIED_ROSE),
            string: hex(LANTERN),
            number: hex(PLAGUE),
            comment: hex(DUST),
            function: hex(MOSS),
            type_name: hex(MOONLIGHT),
            constant: hex(PLAGUE),
            property: hex(CANDLE_FLAME),
            tag: hex(DRIED_ROSE),
            attribute: hex(MOSS),
            operator: hex(DRIED_ROSE),
            punctuation: hex(BONE),
            variable: hex(BONE),
        };
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nosferatu_matches_reference_and_keeps_text_readable() {
        let p = crate::shared::theme::active_theme();
        assert_eq!(p.background, rgb(0x171a1c));
        assert_eq!(p.panel, p.background);
        assert_ne!(p.panel, p.sidebar);
        assert_eq!(p.border, rgb(0x25282a));
        let luminance = |c: Rgba| {
            let linear = |v: f32| {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
        };
        for (color, expected) in [
            (p.foreground, 0xd2d0cb),
            (p.subtle, 0x9fa5ad),
            (p.destructive, 0xfd7b6a),
            (p.brand, 0xc8a273),
            (p.tool, 0xf1c760),
            (p.success, 0xcfdac3),
            (p.link, 0x8fa8b4),
            (p.reasoning, 0xb2a5bb),
            (p.warning, 0xec933f),
        ] {
            assert_eq!(color, rgb(expected));
            for bg in [p.background, p.card] {
                let contrast = (luminance(color) + 0.05) / (luminance(bg) + 0.05);
                assert!(
                    contrast >= 4.5,
                    "{color:?} on {bg:?} has contrast {contrast}"
                );
            }
        }
    }

    #[test]
    fn ely_primary_uses_brand_fill_with_inverse_text() {
        let p = ThemePalette::nosferatu();
        let ely = p.ely_palette();
        assert_eq!(ely.accent, Hsla::from(p.brand));
        assert_eq!(ely.on_accent, Hsla::from(p.inverse));
        assert_eq!(ely.bg, Hsla::from(p.background));
    }
}
