//! Visual language for GP Studio: a flat, quiet neutral dark surface in the
//! modern (Apple-style) idiom — layering by fill steps only, hairline
//! separators instead of boxed strokes, one system-blue accent, generous
//! corner radii. Every custom widget pulls its colours from here.

use std::sync::Arc;

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, RichText, Stroke};

// ---- Surfaces (darkest -> raised), one fill step apart -------------------------
pub const STAGE: Color32 = Color32::from_rgb(18, 18, 20);
pub const SURFACE_0: Color32 = Color32::from_rgb(24, 24, 26);
pub const SURFACE_1: Color32 = Color32::from_rgb(28, 28, 30);
pub const SURFACE_2: Color32 = Color32::from_rgb(44, 44, 46);
pub const SURFACE_3: Color32 = Color32::from_rgb(58, 58, 60);
pub const SURFACE_4: Color32 = Color32::from_rgb(72, 72, 74);

// ---- Lines & text --------------------------------------------------------------
// Hairlines are a 1px brightness step above the surface (translucent white
// over the dark grey system background, baked to opaque grey).
pub const LINE: Color32 = Color32::from_rgb(48, 48, 50);
pub const LINE_STRONG: Color32 = Color32::from_rgb(72, 72, 74);
pub const TEXT: Color32 = Color32::from_rgb(245, 245, 247);
pub const TEXT_SOFT: Color32 = Color32::from_rgb(209, 209, 214);
pub const MUTED: Color32 = Color32::from_rgb(152, 152, 157);
pub const MUTED_2: Color32 = Color32::from_rgb(134, 134, 139);
pub const FAINT: Color32 = Color32::from_rgb(110, 110, 115);

// ---- Accent: system blue --------------------------------------------------------
pub const ACCENT: Color32 = Color32::from_rgb(10, 132, 255);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(64, 156, 255);
pub const ACCENT_PRESSED: Color32 = Color32::from_rgb(0, 102, 204);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(25, 47, 71);
pub const ACCENT_DARK: Color32 = Color32::from_rgb(255, 255, 255);

// ---- Functional status (system colours, never decoration) -----------------------
pub const RED: Color32 = Color32::from_rgb(255, 69, 58);
pub const RED_SOFT: Color32 = Color32::from_rgb(82, 49, 48);
pub const GREEN: Color32 = Color32::from_rgb(48, 209, 88);
pub const AMBER: Color32 = Color32::from_rgb(255, 159, 10);
pub const AMBER_SOFT: Color32 = Color32::from_rgb(82, 65, 40);

pub const FAMILY_BOLD: &str = "gp-bold";

// eframe's immediate child viewport has no public HWND. Only visit top-level
// winit windows on this UI thread when creating a native viewport.
#[cfg(windows)]
pub fn dark_title_bars() {
    use windows_sys::Win32::{
        Foundation::HWND,
        Graphics::{Dwm::*, Gdi::{RedrawWindow, RDW_FRAME, RDW_INVALIDATE}},
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{EnumThreadWindows, GetClassNameW},
    };
    unsafe extern "system" fn apply(hwnd: HWND, _: isize) -> i32 {
        let mut class = [0u16; 64];
        let len = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
        if !class[..len as usize].iter().copied().eq("Window Class".encode_utf16()) {
            return 1;
        }
        let set = |attr: i32, value: u32| unsafe {
            DwmSetWindowAttribute(hwnd, attr as u32, (&value as *const u32).cast(), 4)
        };
        if set(DWMWA_USE_IMMERSIVE_DARK_MODE, 1) < 0 {
            set(19, 1); // Earlier Windows 10 dark-mode attribute.
        }
        // Windows 11 accepts explicit COLORREF values (BGR).
        set(DWMWA_CAPTION_COLOR, 0x00201c1b);
        set(DWMWA_TEXT_COLOR, 0x00fafafa);
        unsafe { RedrawWindow(hwnd, std::ptr::null(), std::ptr::null_mut(), RDW_FRAME | RDW_INVALIDATE); }
        1
    }
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(apply), 0); }
}

/// Register bundled Chinese font + a real bold face. Latin monospace stays
/// monospaced and falls back to YaHei for Chinese labels.
pub fn setup_look(ctx: &egui::Context) {
    #[cfg(windows)]
    dark_title_bars();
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
    v.window_stroke = Stroke::new(1.0, LINE);
    v.window_corner_radius = egui::CornerRadius::same(16);
    v.menu_corner_radius = egui::CornerRadius::same(10);
    v.faint_bg_color = SURFACE_2;
    v.extreme_bg_color = SURFACE_0;
    v.text_edit_bg_color = Some(SURFACE_0);
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = ACCENT;
    v.selection.bg_fill = Color32::from_rgb(22, 65, 109);
    v.selection.stroke = Stroke::NONE;
    v.resize_corner_size = 10.0;
    v.error_fg_color = RED;
    v.warn_fg_color = AMBER;

    // Flat widgets: layering by fill only, no drawn outlines anywhere.
    let radius = egui::CornerRadius::same(8);
    v.widgets.noninteractive.bg_fill = SURFACE_1;
    v.widgets.noninteractive.weak_bg_fill = SURFACE_1;
    v.widgets.noninteractive.bg_stroke = Stroke::NONE;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SOFT);
    v.widgets.noninteractive.corner_radius = radius;

    v.widgets.inactive.bg_fill = SURFACE_2;
    v.widgets.inactive.weak_bg_fill = SURFACE_2;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.corner_radius = radius;
    v.widgets.inactive.expansion = 0.0;

    v.widgets.hovered.bg_fill = SURFACE_3;
    v.widgets.hovered.weak_bg_fill = SURFACE_3;
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.hovered.corner_radius = radius;
    v.widgets.hovered.expansion = 0.0;

    v.widgets.active.bg_fill = SURFACE_4;
    v.widgets.active.weak_bg_fill = SURFACE_4;
    v.widgets.active.bg_stroke = Stroke::NONE;
    v.widgets.active.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.active.corner_radius = radius;
    v.widgets.active.expansion = 0.0;

    v.widgets.open.bg_fill = SURFACE_3;
    v.widgets.open.weak_bg_fill = SURFACE_3;
    v.widgets.open.bg_stroke = Stroke::NONE;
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
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
        style.spacing.combo_width = 96.0;
        style.spacing.scroll.bar_width = 6.0;
        style.spacing.scroll.floating = true;
        style.interaction.selectable_labels = false;
    });
}

/// Workspace and effect editor colours. Pedal artwork uses the pack palette.
pub(crate) mod studio {
    pub use super::*;
    pub const STAGE: Color32 = Color32::from_rgb(17, 25, 35);
    pub const SURFACE_0: Color32 = Color32::from_rgb(20, 34, 53);
    pub const SURFACE_1: Color32 = Color32::from_rgb(25, 43, 66);
    pub const SURFACE_2: Color32 = Color32::from_rgb(32, 52, 77);
    pub const SURFACE_3: Color32 = Color32::from_rgb(48, 69, 96);
    pub const SURFACE_4: Color32 = Color32::from_rgb(67, 92, 118);
    pub const LINE: Color32 = Color32::from_rgb(41, 62, 88);
    pub const LINE_STRONG: Color32 = Color32::from_rgb(82, 108, 134);
    pub const TEXT: Color32 = Color32::from_rgb(205, 215, 225);
    pub const TEXT_SOFT: Color32 = Color32::from_rgb(182, 197, 212);
    pub const MUTED: Color32 = Color32::from_rgb(153, 174, 195);
    pub const MUTED_2: Color32 = Color32::from_rgb(137, 159, 181);
    pub const ACCENT: Color32 = Color32::from_rgb(199, 158, 103);
    pub const ACCENT_HOVER: Color32 = Color32::from_rgb(215, 184, 136);
    pub const ACCENT_PRESSED: Color32 = Color32::from_rgb(128, 101, 72);
    pub const ACCENT_SOFT: Color32 = Color32::from_rgb(38, 62, 89);
    pub const ACCENT_DARK: Color32 = Color32::from_rgb(23, 32, 43);
    pub const RED: Color32 = Color32::from_rgb(220, 130, 121);
    pub const AMBER: Color32 = Color32::from_rgb(199, 158, 103);

    pub const METER_GREEN: Color32 = Color32::from_rgb(64, 175, 107);
    pub const SAND: Color32 = Color32::from_rgb(173, 159, 137);
    pub const TRANSPORT_INK: Color32 = Color32::from_rgb(25, 30, 37);
    pub const COPPER: Color32 = Color32::from_rgb(100, 51, 31);
    pub const SAND_RAIL: Color32 = Color32::from_rgb(136, 122, 102);

    pub fn transport_style(ui: &mut egui::Ui) {
        let v = ui.visuals_mut();
        *v = egui::Visuals::light();
        v.override_text_color = Some(TRANSPORT_INK);
        v.panel_fill = SAND;
        v.window_fill = SAND;
        v.selection.bg_fill = Color32::from_rgb(153, 135, 110);
        v.selection.stroke = Stroke::new(1., COPPER);
        let w = &mut v.widgets;
        for (widget, fill) in [
            (&mut w.inactive, SAND),
            (&mut w.hovered, Color32::from_rgb(187, 174, 153)),
            (&mut w.active, Color32::from_rgb(160, 143, 119)),
            (&mut w.open, Color32::from_rgb(160, 143, 119)),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.bg_stroke = Stroke::NONE;
            widget.fg_stroke = Stroke::new(1., TRANSPORT_INK);
            widget.corner_radius = egui::CornerRadius::same(4);
        }
    }

    pub fn workspace_style(ui: &mut egui::Ui) {
        let v = ui.visuals_mut();
        v.override_text_color = Some(TEXT);
        v.panel_fill = SURFACE_1;
        v.window_fill = SURFACE_1;
        v.window_stroke = Stroke::new(1., LINE_STRONG);
        v.selection.bg_fill = ACCENT_SOFT;
        v.selection.stroke = Stroke::new(1., ACCENT);
        v.hyperlink_color = ACCENT;
        let w = &mut v.widgets;
        for (widget, fill) in [
            (&mut w.noninteractive, SURFACE_1),
            (&mut w.inactive, SURFACE_2),
            (&mut w.hovered, SURFACE_3),
            (&mut w.active, SURFACE_4),
            (&mut w.open, ACCENT_SOFT),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.corner_radius = egui::CornerRadius::same(5);
        }
        w.noninteractive.bg_stroke = Stroke::new(1., LINE);
    }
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

