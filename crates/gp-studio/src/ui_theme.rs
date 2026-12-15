//! Visual language for GP Studio: a quiet, cool-neutral studio surface with a
//! single warm copper accent. Every custom widget pulls its colours from here.

use std::sync::Arc;

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, RichText, Stroke};

// ---- Surfaces (deep -> raised) -------------------------------------------------
pub const STAGE: Color32 = Color32::from_rgb(14, 16, 19);
pub const SURFACE_0: Color32 = Color32::from_rgb(17, 19, 23);
pub const SURFACE_1: Color32 = Color32::from_rgb(21, 24, 29);
pub const SURFACE_2: Color32 = Color32::from_rgb(27, 31, 37);
pub const SURFACE_3: Color32 = Color32::from_rgb(34, 39, 47);
pub const SURFACE_4: Color32 = Color32::from_rgb(43, 49, 59);

// ---- Lines & text --------------------------------------------------------------
pub const LINE: Color32 = Color32::from_rgb(38, 43, 51);
pub const LINE_STRONG: Color32 = Color32::from_rgb(55, 62, 74);
pub const TEXT: Color32 = Color32::from_rgb(236, 234, 229);
pub const TEXT_SOFT: Color32 = Color32::from_rgb(203, 207, 213);
pub const MUTED: Color32 = Color32::from_rgb(160, 168, 180);
pub const MUTED_2: Color32 = Color32::from_rgb(112, 121, 134);
pub const FAINT: Color32 = Color32::from_rgb(78, 86, 98);

// ---- Accent: warm copper --------------------------------------------------------
pub const ACCENT: Color32 = Color32::from_rgb(228, 162, 98);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(242, 181, 121);
pub const ACCENT_PRESSED: Color32 = Color32::from_rgb(198, 134, 78);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(51, 38, 26);
pub const ACCENT_SOFT_HOVER: Color32 = Color32::from_rgb(66, 48, 31);
pub const ACCENT_LINE: Color32 = Color32::from_rgb(112, 82, 52);
pub const ACCENT_DARK: Color32 = Color32::from_rgb(31, 21, 12);

// ---- Functional status (kept muted; never used as decoration) --------------------
pub const RED: Color32 = Color32::from_rgb(226, 112, 108);
pub const RED_SOFT: Color32 = Color32::from_rgb(59, 32, 33);
pub const GREEN: Color32 = Color32::from_rgb(121, 194, 157);
pub const GREEN_SOFT: Color32 = Color32::from_rgb(27, 48, 40);
pub const AMBER: Color32 = Color32::from_rgb(228, 174, 98);
pub const AMBER_SOFT: Color32 = Color32::from_rgb(53, 41, 24);

pub const FAMILY_BOLD: &str = "gp-bold";

/// Register bundled Chinese font + a real bold face. Latin monospace stays
/// monospaced and falls back to YaHei for Chinese labels.
pub fn setup_look(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    if let Ok(bytes) = std::fs::read("C:\\Windows\\Fonts\\msyh.ttc") {
        fonts.font_data.insert("yahei".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "yahei".to_owned());
        fonts.families.entry(FontFamily::Monospace).or_default().push("yahei".to_owned());
    }
    if let Ok(bytes) = std::fs::read("C:\\Windows\\Fonts\\msyhbd.ttc") {
        fonts.font_data.insert("yahei-bold".to_owned(), Arc::new(FontData::from_owned(bytes)));
        let mut family = vec!["yahei-bold".to_owned()];
        if fonts.font_data.contains_key("yahei") {
            family.push("yahei".to_owned());
        }
        for fallback in ["Ubuntu-Light", "NotoEmoji-Regular", "emoji-icon-font"] {
            if fonts.font_data.contains_key(fallback) {
                family.push(fallback.to_owned());
            }
        }
        fonts.families.insert(FontFamily::Name(FAMILY_BOLD.into()), family);
    }
    ctx.set_fonts(fonts);

    // Never let the system's light theme leak white default widgets into the app.
    ctx.set_theme(egui::ThemePreference::Dark);

    let mut v = egui::Visuals::dark();
    v.panel_fill = SURFACE_1;
    v.window_fill = SURFACE_1;
    v.window_stroke = Stroke::new(1.0, LINE_STRONG);
    v.window_corner_radius = egui::CornerRadius::same(12);
    v.menu_corner_radius = egui::CornerRadius::same(8);
    v.faint_bg_color = SURFACE_2;
    v.extreme_bg_color = SURFACE_0;
    v.text_edit_bg_color = Some(SURFACE_0);
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = ACCENT;
    v.selection.bg_fill = Color32::from_rgb(83, 60, 38);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.resize_corner_size = 10.0;
    v.error_fg_color = RED;
    v.warn_fg_color = AMBER;

    let radius = egui::CornerRadius::same(8);
    v.widgets.noninteractive.bg_fill = SURFACE_1;
    v.widgets.noninteractive.weak_bg_fill = SURFACE_1;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SOFT);
    v.widgets.noninteractive.corner_radius = radius;

    v.widgets.inactive.bg_fill = SURFACE_2;
    v.widgets.inactive.weak_bg_fill = SURFACE_2;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE_STRONG);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.corner_radius = radius;
    v.widgets.inactive.expansion = 0.0;

    v.widgets.hovered.bg_fill = SURFACE_3;
    v.widgets.hovered.weak_bg_fill = SURFACE_3;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(82, 92, 108));
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.hovered.corner_radius = radius;
    v.widgets.hovered.expansion = 0.0;

    v.widgets.active.bg_fill = SURFACE_4;
    v.widgets.active.weak_bg_fill = SURFACE_4;
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.active.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.active.corner_radius = radius;
    v.widgets.active.expansion = 0.0;

    v.widgets.open.bg_fill = SURFACE_3;
    v.widgets.open.weak_bg_fill = SURFACE_3;
    v.widgets.open.bg_stroke = Stroke::new(1.0, ACCENT_LINE);
    v.widgets.open.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.open.corner_radius = radius;
    v.widgets.open.expansion = 0.0;

    ctx.set_visuals(v);

    ctx.all_styles_mut(|style| {
        use egui::{FontFamily as FF, TextStyle};
        style.text_styles.insert(TextStyle::Heading, FontId::new(20.0, FF::Name(FAMILY_BOLD.into())));
        style.text_styles.insert(TextStyle::Body, FontId::new(13.0, FF::Proportional));
        style.text_styles.insert(TextStyle::Button, FontId::new(12.5, FF::Proportional));
        style.text_styles.insert(TextStyle::Small, FontId::new(11.0, FF::Proportional));
        style.text_styles.insert(TextStyle::Monospace, FontId::new(12.5, FF::Monospace));
        style.spacing.item_spacing = egui::vec2(8.0, 7.0);
        style.spacing.button_padding = egui::vec2(10.0, 6.0);
        style.spacing.combo_width = 96.0;
        style.spacing.scroll.bar_width = 6.0;
        style.spacing.scroll.floating = true;
        style.interaction.selectable_labels = false;
    });
}

/// Real bold font (YaHei Bold) for titles, buttons and key values.
pub fn bold(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text.into()).font(FontId::new(size, FontFamily::Name(FAMILY_BOLD.into()))).color(color)
}

/// Monospaced, letter-spaced secondary label for real model IDs / timecodes.
pub fn mono(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text.into()).font(FontId::new(size, FontFamily::Monospace)).color(color)
}

/// Uppercase section eyebrow with breathing room.
pub fn eyebrow(text: impl Into<String>, color: Color32) -> RichText {
    RichText::new(text.into()).font(FontId::new(10.0, FontFamily::Name(FAMILY_BOLD.into()))).color(color)
}

pub fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

