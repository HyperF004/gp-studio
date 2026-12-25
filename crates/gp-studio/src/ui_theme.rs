//! Visual language for GP Studio: flat graphite surfaces with a bright azure
//! accent and #C2C2C2 controls, matching the track dock (#4A4A4A) and the dark
//! transport footer. Layering is by fill steps only; hairline separators
//! instead of boxed strokes; small corner radii. Every custom widget pulls its
//! colours from here.

use std::sync::Arc;

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, RichText, Stroke};

// ---- Surfaces (darkest -> raised), one fill step apart -------------------------
pub const STAGE: Color32 = Color32::from_rgb(28, 28, 28);
pub const SURFACE_0: Color32 = Color32::from_rgb(30, 30, 30);
pub const SURFACE_1: Color32 = Color32::from_rgb(40, 40, 40);
pub const SURFACE_2: Color32 = Color32::from_rgb(56, 56, 56);
pub const SURFACE_3: Color32 = Color32::from_rgb(72, 72, 72);
pub const SURFACE_4: Color32 = Color32::from_rgb(92, 92, 92);

// ---- Lines & text --------------------------------------------------------------
pub const LINE: Color32 = Color32::from_rgb(54, 54, 54);
pub const LINE_STRONG: Color32 = Color32::from_rgb(86, 86, 86);
pub const TEXT: Color32 = Color32::from_rgb(244, 244, 244);
pub const TEXT_SOFT: Color32 = Color32::from_rgb(208, 208, 208);
pub const MUTED: Color32 = Color32::from_rgb(170, 170, 170);
pub const MUTED_2: Color32 = Color32::from_rgb(148, 148, 148);
pub const FAINT: Color32 = Color32::from_rgb(124, 124, 124);

// ---- Accent: bright azure for active controls, selected tabs and the transport ----
pub const ACCENT: Color32 = Color32::from_rgb(77, 163, 255);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(128, 190, 255);
pub const ACCENT_PRESSED: Color32 = Color32::from_rgb(47, 127, 214);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(42, 68, 102);
pub const ACCENT_DARK: Color32 = Color32::from_rgb(12, 24, 40);

// ---- Functional status (never decoration) --------------------------------------
pub const RED: Color32 = Color32::from_rgb(238, 112, 102);
pub const RED_SOFT: Color32 = Color32::from_rgb(82, 49, 48);
pub const GREEN: Color32 = Color32::from_rgb(72, 192, 122);
pub const AMBER: Color32 = Color32::from_rgb(234, 178, 86);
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
        set(DWMWA_CAPTION_COLOR, 0x001c1c1c);
        set(DWMWA_TEXT_COLOR, 0x00fafafa);
        unsafe { RedrawWindow(hwnd, std::ptr::null(), std::ptr::null_mut(), RDW_FRAME | RDW_INVALIDATE); }
        1
    }
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(apply), 0); }
}

/// Use locally installed faces only. Never redistribute system fonts.
fn studio_fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let system = std::env::var_os("SystemRoot").map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows")).join("Fonts");
    let user = std::env::var_os("LOCALAPPDATA").map(|p| std::path::PathBuf::from(p).join(r"Microsoft\Windows\Fonts"));
    let mut regular = Vec::new();
    let mut bold = Vec::new();
    for (name, file, strong) in [
        ("pingfang", "PingFangSC-Regular.otf", false),
        ("pingfang-semibold", "PingFangSC-Semibold.otf", true),
        ("heiti", "/System/Library/Fonts/STHeiti Light.ttc", false),
        ("heiti-bold", "/System/Library/Fonts/STHeiti Medium.ttc", true),
    ] {
        let Some(bytes) = user.iter().chain([&system]).find_map(|dir| std::fs::read(dir.join(file)).ok()) else {
            continue;
        };
        fonts.font_data.insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
        if strong { bold.push(name.to_owned()); } else { regular.push(name.to_owned()); }
    }
    // Keep the default fixed-width digits for the clock, ruler and meters.
    fonts.families.entry(FontFamily::Monospace).or_default().extend(regular.iter().cloned());
    let body = fonts.families.entry(FontFamily::Proportional).or_default();
    body.splice(..0, regular);
    bold.extend(body.iter().cloned());
    fonts.families.insert(FontFamily::Name(FAMILY_BOLD.into()), bold);
    fonts
}

pub fn setup_look(ctx: &egui::Context) {
    #[cfg(windows)]
    dark_title_bars();
    ctx.set_fonts(studio_fonts());

    // Never let the system's light theme leak white default widgets into the app.
    ctx.set_theme(egui::ThemePreference::Dark);

    let mut v = egui::Visuals::dark();
    v.panel_fill = SURFACE_1;
    v.window_fill = SURFACE_1;
    v.window_stroke = Stroke::new(1.0, LINE);
    v.window_corner_radius = egui::CornerRadius::same(8);
    v.menu_corner_radius = egui::CornerRadius::same(6);
    v.faint_bg_color = SURFACE_2;
    v.extreme_bg_color = SURFACE_0;
    v.text_edit_bg_color = Some(SURFACE_0);
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = ACCENT;
    v.selection.bg_fill = ACCENT_SOFT;
    v.selection.stroke = Stroke::NONE;
    v.resize_corner_size = 10.0;
    v.error_fg_color = RED;
    v.warn_fg_color = AMBER;

    // Flat widgets: layering by fill only, no drawn outlines anywhere.
    let radius = egui::CornerRadius::same(5);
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
/// Everything shares the root graphite / sand palette; only the dock and
/// transport additions live here.
pub(crate) mod studio {
    pub use super::*;
    pub const TRACK_CONTROL: Color32 = Color32::from_gray(0xC2);
    pub const TRACK_DOCK: Color32 = Color32::from_gray(0x4A);
    /// Selected track row: a clear neutral step above the #4A4A4A dock.
    pub const TRACK_ACTIVE: Color32 = Color32::from_rgb(94, 94, 94);

    pub const METER_GREEN: Color32 = Color32::from_rgb(64, 175, 107);
    /// Transport footer below the track dock: dark graphite with azure accents.
    pub const TRANSPORT_BG: Color32 = Color32::from_rgb(42, 42, 42);
    pub const TRANSPORT_FG: Color32 = Color32::from_rgb(214, 214, 214);
    pub const TRANSPORT_ACCENT: Color32 = ACCENT;
    pub const TRANSPORT_RAIL: Color32 = Color32::from_rgb(90, 90, 90);
    /// Score playhead and current-beat wash: azure ink that reads on white paper.
    pub const PLAYHEAD: Color32 = Color32::from_rgb(47, 127, 214);

    pub fn transport_style(ui: &mut egui::Ui) {
        let v = ui.visuals_mut();
        *v = egui::Visuals::dark();
        v.override_text_color = Some(TRANSPORT_FG);
        v.panel_fill = TRANSPORT_BG;
        v.window_fill = TRANSPORT_BG;
        v.selection.bg_fill = ACCENT_SOFT;
        v.selection.stroke = Stroke::new(1., ACCENT);
        let w = &mut v.widgets;
        for (widget, fill) in [
            (&mut w.inactive, Color32::from_rgb(58, 58, 58)),
            (&mut w.hovered, Color32::from_rgb(72, 72, 72)),
            (&mut w.active, ACCENT_SOFT),
            (&mut w.open, ACCENT_SOFT),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.bg_stroke = Stroke::NONE;
            widget.fg_stroke = Stroke::new(1., TRANSPORT_FG);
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
            widget.bg_stroke = Stroke::NONE;
            widget.corner_radius = egui::CornerRadius::same(4);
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

