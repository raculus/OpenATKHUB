use crate::config::ThemeMode;
use eframe::egui;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWINDOWATTRIBUTE, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    REG_VALUE_TYPE,
};

/// Monochrome icon codepoints present in both Windows 11 `SegoeIcons.ttf`
/// (Segoe Fluent Icons) and Windows 10 `segmdl2.ttf` (Segoe MDL2 Assets).
pub mod icons {
    pub const DEVICES: &str = "\u{E772}";
    pub const MOUSE: &str = "\u{E962}";
    pub const HEADSET: &str = "\u{E95B}";
    pub const AUTO_PROFILE: &str = "\u{E8F1}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const REFRESH: &str = "\u{E72C}";
    pub const POWER: &str = "\u{E7E8}";
    pub const LIGHTNING: &str = "\u{E945}";
    pub const SUN: &str = "\u{E706}";
    pub const MOON: &str = "\u{E708}";
    pub const AUTO_THEME: &str = "\u{E793}";
    pub const DELETE: &str = "\u{E74D}";
    pub const FOLDER: &str = "\u{E8E5}";
    pub const SEARCH: &str = "\u{E721}";
    pub const CLOSE: &str = "\u{E711}";
    pub const OPEN_EXT: &str = "\u{E8A7}";
    pub const WARNING: &str = "\u{E7BA}";
    pub const WINDOW: &str = "\u{E737}";
    pub const ADD: &str = "\u{E710}";
    pub const EDIT: &str = "\u{E70F}";
    pub const CHECK: &str = "\u{E73E}";
    pub const BACK: &str = "\u{E72B}";
    pub const WIN_MINIMIZE: &str = "\u{E921}";
    pub const WIN_MAXIMIZE: &str = "\u{E922}";
    pub const WIN_RESTORE: &str = "\u{E923}";
    pub const WIN_CLOSE: &str = "\u{E8BB}";
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub is_dark: bool,
    pub bg_base: egui::Color32,
    pub bg_panel: egui::Color32,
    pub bg_card: egui::Color32,
    pub bg_elevated: egui::Color32,
    pub border: egui::Color32,
    pub border_subtle: egui::Color32,
    pub text_primary: egui::Color32,
    pub text_secondary: egui::Color32,
    pub text_muted: egui::Color32,
    pub accent: egui::Color32,
    pub accent_soft: egui::Color32,
    pub accent_text: egui::Color32,
    pub success: egui::Color32,
    pub warning: egui::Color32,
    pub danger: egui::Color32,
}

impl Palette {
    pub fn for_dark(dark: bool) -> Self {
        if dark {
            Self {
                is_dark: true,
                bg_base: egui::Color32::from_rgb(0x12, 0x14, 0x18),
                bg_panel: egui::Color32::from_rgb(0x17, 0x1A, 0x20),
                bg_card: egui::Color32::from_rgb(0x1E, 0x22, 0x2A),
                bg_elevated: egui::Color32::from_rgb(0x26, 0x2B, 0x35),
                border: egui::Color32::from_rgb(0x2E, 0x34, 0x40),
                border_subtle: egui::Color32::from_rgb(0x24, 0x29, 0x33),
                text_primary: egui::Color32::from_rgb(0xF3, 0xF4, 0xF6),
                text_secondary: egui::Color32::from_rgb(0xA1, 0xA9, 0xB8),
                text_muted: egui::Color32::from_rgb(0x6E, 0x76, 0x85),
                accent: egui::Color32::from_rgb(0xF9, 0x73, 0x16),
                accent_soft: egui::Color32::from_rgba_unmultiplied(0xF9, 0x73, 0x16, 38),
                accent_text: egui::Color32::from_rgb(0xFB, 0x92, 0x3C),
                success: egui::Color32::from_rgb(0x22, 0xC5, 0x5E),
                warning: egui::Color32::from_rgb(0xF5, 0x9E, 0x0B),
                danger: egui::Color32::from_rgb(0xEF, 0x44, 0x44),
            }
        } else {
            Self {
                is_dark: false,
                bg_base: egui::Color32::from_rgb(0xF4, 0xF5, 0xF7),
                bg_panel: egui::Color32::from_rgb(0xFF, 0xFF, 0xFF),
                bg_card: egui::Color32::from_rgb(0xFF, 0xFF, 0xFF),
                bg_elevated: egui::Color32::from_rgb(0xEE, 0xF0, 0xF4),
                border: egui::Color32::from_rgb(0xDE, 0xE2, 0xEA),
                border_subtle: egui::Color32::from_rgb(0xEA, 0xED, 0xF2),
                text_primary: egui::Color32::from_rgb(0x11, 0x18, 0x27),
                text_secondary: egui::Color32::from_rgb(0x4B, 0x55, 0x63),
                text_muted: egui::Color32::from_rgb(0x88, 0x91, 0xA0),
                accent: egui::Color32::from_rgb(0xEA, 0x58, 0x0C),
                accent_soft: egui::Color32::from_rgba_unmultiplied(0xEA, 0x58, 0x0C, 26),
                accent_text: egui::Color32::from_rgb(0xC2, 0x41, 0x0C),
                success: egui::Color32::from_rgb(0x16, 0xA3, 0x4A),
                warning: egui::Color32::from_rgb(0xD9, 0x77, 0x06),
                danger: egui::Color32::from_rgb(0xDC, 0x26, 0x26),
            }
        }
    }
}

fn read_personalize_dword(value_name: &str) -> Option<u32> {
    let subkey: Vec<u16> = OsStr::new("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let name: Vec<u16> = OsStr::new(value_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let mut data: u32 = 0;
        let mut data_len: u32 = std::mem::size_of::<u32>() as u32;
        let mut reg_type = REG_VALUE_TYPE::default();
        let res = RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut data_len),
        );
        let _ = RegCloseKey(hkey);
        if res.is_ok() && reg_type == REG_DWORD {
            Some(data)
        } else {
            None
        }
    }
}

pub fn system_apps_dark_mode() -> bool {
    read_personalize_dword("AppsUseLightTheme").map(|v| v == 0).unwrap_or(true)
}

pub fn system_tray_dark_mode() -> bool {
    read_personalize_dword("SystemUsesLightTheme")
        .or_else(|| read_personalize_dword("AppsUseLightTheme"))
        .map(|v| v == 0)
        .unwrap_or(true)
}

pub fn resolve_app_dark(mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::Auto => system_apps_dark_mode(),
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
    }
}

pub fn resolve_tray_dark(mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::Auto => system_tray_dark_mode(),
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
    }
}

pub fn set_dwm_dark_mode(hwnd_raw: isize, dark: bool) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
    let val: i32 = if dark { 1 } else { 0 };
    unsafe {
        if DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &val as *const i32 as *const std::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        )
        .is_err()
        {
            // Fallback for older Windows 10 builds (1809/1903)
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWINDOWATTRIBUTE(19),
                &val as *const i32 as *const std::ffi::c_void,
                std::mem::size_of::<i32>() as u32,
            );
        }
    }
}

pub fn set_dwm_popup_style(hwnd_raw: isize, dark: bool) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
    let corner_pref = DWMWCP_ROUND.0;
    // COLORREF is 0x00BBGGRR
    let border_color: u32 = if dark { 0x0038322E } else { 0x00E4DFDA };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner_pref as *const i32 as *const std::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_color as *const u32 as *const std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

pub fn apply_egui_theme(ctx: &egui::Context, dark: bool) {
    let p = Palette::for_dark(dark);
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    visuals.override_text_color = Some(p.text_primary);
    visuals.window_fill = p.bg_panel;
    visuals.panel_fill = p.bg_base;
    visuals.faint_bg_color = p.bg_elevated;
    visuals.extreme_bg_color = if dark {
        egui::Color32::from_rgb(0x0E, 0x10, 0x14)
    } else {
        egui::Color32::from_rgb(0xEC, 0xEE, 0xF2)
    };
    visuals.code_bg_color = p.bg_elevated;

    visuals.window_rounding = egui::Rounding::same(10.0);
    visuals.menu_rounding = egui::Rounding::same(8.0);
    visuals.window_stroke = egui::Stroke::new(1.0_f32, p.border);
    visuals.window_shadow = egui::Shadow {
        offset: [0.0, 4.0].into(),
        blur: 14.0,
        spread: 0.0,
        color: egui::Color32::from_black_alpha(if dark { 110 } else { 32 }),
    };

    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = egui::Stroke::new(1.0_f32, p.accent);
    visuals.slider_trailing_fill = true;

    visuals.widgets.noninteractive.bg_fill = p.bg_card;
    visuals.widgets.noninteractive.weak_bg_fill = p.bg_card;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, p.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, p.text_secondary);
    visuals.widgets.noninteractive.rounding = egui::Rounding::same(8.0);

    visuals.widgets.inactive.bg_fill = p.bg_elevated;
    visuals.widgets.inactive.weak_bg_fill = p.bg_elevated;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, p.border);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.inactive.rounding = egui::Rounding::same(7.0);

    visuals.widgets.hovered.bg_fill = if dark {
        egui::Color32::from_rgb(0x2F, 0x35, 0x42)
    } else {
        egui::Color32::from_rgb(0xE4, 0xE7, 0xEE)
    };
    visuals.widgets.hovered.weak_bg_fill = visuals.widgets.hovered.bg_fill;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, p.accent);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.5_f32, p.text_primary);
    visuals.widgets.hovered.rounding = egui::Rounding::same(7.0);

    visuals.widgets.active.bg_fill = p.accent_soft;
    visuals.widgets.active.weak_bg_fill = p.accent_soft;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.5_f32, p.accent);
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.5_f32, p.text_primary);
    visuals.widgets.active.rounding = egui::Rounding::same(7.0);

    visuals.widgets.open.bg_fill = p.bg_elevated;
    visuals.widgets.open.weak_bg_fill = p.bg_elevated;
    visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0_f32, p.accent);
    visuals.widgets.open.fg_stroke = egui::Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.open.rounding = egui::Rounding::same(7.0);

    visuals.hyperlink_color = p.accent_text;
    visuals.warn_fg_color = p.warning;
    visuals.error_fg_color = p.danger;

    let mut style = (*ctx.style()).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.spacing.window_margin = egui::Margin::same(14.0);
    style.spacing.slider_width = 180.0;
    style.spacing.interact_size.y = 26.0;
    style.spacing.scroll = egui::style::ScrollStyle {
        bar_width: 6.0,
        bar_inner_margin: 6.0,
        ..egui::style::ScrollStyle::solid()
    };
    ctx.set_style(style);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_theme_explicit_modes() {
        assert!(!resolve_app_dark(ThemeMode::Light));
        assert!(resolve_app_dark(ThemeMode::Dark));
        assert!(!resolve_tray_dark(ThemeMode::Light));
        assert!(resolve_tray_dark(ThemeMode::Dark));
    }

    #[test]
    fn test_palette_contrast_sanity() {
        let dark = Palette::for_dark(true);
        let light = Palette::for_dark(false);
        assert!(dark.is_dark);
        assert!(!light.is_dark);
        assert_ne!(dark.bg_base, light.bg_base);
        assert_ne!(dark.text_primary, light.text_primary);
    }
}
