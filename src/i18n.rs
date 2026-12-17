use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Display;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

const BUILTIN_KO_JSON: &str = include_str!("../locales/ko.json");
const BUILTIN_EN_JSON: &str = include_str!("../locales/en.json");

pub const DEFAULT_LANGUAGE_CODE: &str = "ko";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocaleMeta {
    pub code: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Strings {
    // Navigation & status bar
    pub tab_devices: String,
    pub tab_mouse: String,
    pub tab_headset: String,
    pub tab_auto_profile: String,
    pub tab_settings: String,
    pub btn_refresh: String,
    pub active_rule_tpl: String,

    // Devices tab
    pub devices_heading: String,
    pub devices_empty: String,
    pub kind_mouse: String,
    pub kind_headset: String,
    pub status_sleeping_offline: String,
    pub battery_charging_tpl: String,
    pub battery_label_tpl: String,
    pub voltage_label_tpl: String,
    pub status_query_error_tpl: String,
    pub mouse_summary_tpl: String,
    pub quick_profile_switch: String,
    pub headset_summary_tpl: String,
    pub on_label: String,
    pub off_label: String,
    pub btn_device_settings: String,
    pub btn_back: String,

    // Mouse tab
    pub mouse_none: String,
    pub mouse_heading_tpl: String,
    pub mouse_loading_hint: String,
    pub mouse_onboard_profile: String,
    pub mouse_profile_tpl: String,
    pub mouse_polling_rate: String,
    pub mouse_dpi_stages: String,
    pub mouse_dpi_stage_hint: String,
    pub mouse_stage_tpl: String,
    pub mouse_debounce: String,
    pub mouse_lod: String,
    pub mouse_lod_low: String,
    pub mouse_lod_mid: String,
    pub mouse_lod_high: String,
    pub mouse_sensor_mode: String,
    pub mouse_sensor_lp: String,
    pub mouse_sensor_hp: String,
    pub mouse_sensor_corded: String,
    pub mouse_sleep_time: String,
    pub mouse_motion_sync: String,
    pub mouse_angle_snapping: String,
    pub mouse_ripple_control: String,

    // Headset tab
    pub headset_none: String,
    pub headset_heading_tpl: String,
    pub headset_sleeping_hint: String,
    pub headset_eq_mode: String,
    pub headset_eq_music: String,
    pub headset_eq_game: String,
    pub headset_eq_custom: String,
    pub headset_eq_unknown: String,
    pub headset_surround_71: String,
    pub headset_spatial_sound: String,
    pub headset_sidetone_on: String,
    pub headset_sidetone_vol: String,
    pub headset_auto_off: String,

    // Auto profile tab
    pub auto_heading: String,
    pub auto_enable: String,
    pub auto_default_mouse: String,
    pub auto_debounce: String,
    pub auto_current_fg_tpl: String,
    pub auto_rules_heading: String,
    pub auto_rule_mouse_tpl: String,
    pub auto_rule_headset_tpl: String,
    pub btn_edit: String,
    pub btn_delete: String,
    pub auto_add_heading: String,
    pub auto_edit_heading: String,
    pub auto_rule_name: String,
    pub auto_rule_exe: String,
    pub auto_rule_exe_hint: String,
    pub btn_add_exe: String,
    pub auto_merge_existing_hint_tpl: String,
    pub auto_remove_exe_tip: String,
    pub btn_browse: String,
    pub btn_window_picker_open: String,
    pub btn_window_picker_close: String,
    pub window_picker_title: String,
    pub btn_close: String,
    pub btn_refresh_list: String,
    pub label_search: String,
    pub window_picker_empty: String,
    pub auto_use_mouse: String,
    pub auto_use_headset: String,
    pub btn_add_rule: String,
    pub btn_save_rule: String,
    pub default_rule_name: String,

    // Settings tab
    pub settings_heading: String,
    pub settings_battery_enable: String,
    pub settings_battery_threshold: String,
    pub settings_battery_span: String,
    pub settings_poll_interval: String,
    pub settings_autostart: String,
    pub settings_language: String,
    pub settings_reload_languages: String,
    pub settings_theme: String,
    pub theme_auto: String,
    pub theme_light: String,
    pub theme_dark: String,
    pub settings_use_web_driver: String,
    pub settings_suppress_web_warning: String,

    // Web Driver minimal mode & warning modal
    pub web_driver_mode_notice: String,
    pub btn_change_device_settings: String,
    pub web_driver_modal_title: String,
    pub web_driver_modal_body_tpl: String,
    pub web_driver_dont_warn_again: String,
    pub btn_open_url: String,
    pub btn_cancel: String,
    pub web_driver_open_failed_tpl: String,

    // Tray
    pub tray_open: String,
    pub tray_settings: String,
    pub tray_refresh: String,
    pub tray_profile_tpl: String,
    pub tray_quit: String,
    pub tray_tooltip_empty: String,
    pub tray_tooltip_sleeping: String,
    pub tray_tooltip_connected: String,

    // Notifications
    pub notify_low_battery_title_tpl: String,
    pub notify_low_battery_body_tpl: String,

    // Worker status messages
    pub status_scanning: String,
    pub status_no_devices: String,
    pub status_devices_connected_tpl: String,
    pub status_devices_refreshed_tpl: String,
    pub status_profile_switched_tpl: String,
    pub status_profile_switch_failed_tpl: String,
    pub status_mouse_applied_tpl: String,
    pub status_mouse_apply_failed_tpl: String,
    pub status_headset_applied_tpl: String,
    pub status_headset_apply_failed_tpl: String,
    pub status_config_saved: String,
    pub status_config_save_failed_tpl: String,
    pub status_sleep_resume_profile_tpl: String,
    pub status_auto_switched_tpl: String,
}

impl Strings {
    /// Format a `{0}`, `{1}`, ... template in a single pass without recursive placeholder substitution.
    pub fn format(&self, tpl: &str, args: &[&dyn Display]) -> String {
        let mut out = String::with_capacity(tpl.len() + 16);
        let bytes = tpl.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'{' {
                if let Some(rel_end) = tpl[i + 1..].find('}') {
                    let idx_str = &tpl[i + 1..i + 1 + rel_end];
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        if let Some(arg) = args.get(idx) {
                            use std::fmt::Write;
                            let _ = write!(out, "{arg}");
                            i += rel_end + 2;
                            continue;
                        }
                    }
                }
            }
            let ch = tpl[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    pub fn fmt1(&self, tpl: &str, a0: &dyn Display) -> String {
        self.format(tpl, &[a0])
    }

    pub fn fmt2(&self, tpl: &str, a0: &dyn Display, a1: &dyn Display) -> String {
        self.format(tpl, &[a0, a1])
    }
}

struct LoadedLocale {
    meta: LocaleMeta,
    strings: Arc<Strings>,
}

struct LocaleRegistry {
    by_code: HashMap<String, LoadedLocale>,
    ordered: Vec<LocaleMeta>,
}

static REGISTRY: OnceLock<RwLock<LocaleRegistry>> = OnceLock::new();

pub fn normalize_code(code: &str) -> String {
    let trimmed = code.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "" | "ko" | "korean" => "ko".to_string(),
        "en" | "english" => "en".to_string(),
        other => other.to_string(),
    }
}

fn baseline_strings_value() -> Value {
    let root: Value = serde_json::from_str(BUILTIN_EN_JSON).expect("builtin en.json must be valid JSON");
    root.get("strings")
        .cloned()
        .expect("builtin en.json must contain a 'strings' object")
}

fn parse_locale_json(json_str: &str, fallback_code: Option<&str>, base_strings: &Value) -> Result<LoadedLocale, String> {
    let root: Value = serde_json::from_str(json_str).map_err(|e| format!("Invalid locale JSON: {e}"))?;
    let raw_code = root
        .get("code")
        .and_then(|v| v.as_str())
        .or(fallback_code)
        .ok_or_else(|| "Locale JSON missing 'code'".to_string())?;
    let code = normalize_code(raw_code);
    let name = root
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| code.clone());

    let mut merged = base_strings.clone();
    if let (Some(dst), Some(src)) = (
        merged.as_object_mut(),
        root.get("strings").and_then(|v| v.as_object()),
    ) {
        for (k, v) in src {
            if v.is_string() {
                dst.insert(k.clone(), v.clone());
            }
        }
    }

    let strings: Strings =
        serde_json::from_value(merged).map_err(|e| format!("Locale '{code}' deserialize failed: {e}"))?;
    Ok(LoadedLocale {
        meta: LocaleMeta {
            code,
            name,
        },
        strings: Arc::new(strings),
    })
}

fn load_locales_from_dir(dir: &Path, base_strings: &Value, map: &mut HashMap<String, LoadedLocale>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|ent| ent.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("json")))
        .collect();
    paths.sort();

    for path in paths {
        let stem = path.file_stem().and_then(|s| s.to_str());
        if let Ok(content) = fs::read_to_string(&path) {
            if let Ok(loc) = parse_locale_json(&content, stem, base_strings) {
                map.insert(loc.meta.code.clone(), loc);
            }
        }
    }
}

pub fn locale_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.join("locales"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let exe_locales = parent.join("locales");
            if !dirs.contains(&exe_locales) {
                dirs.push(exe_locales);
            }
        }
    }
    if let Some(user_dir) = user_locales_dir() {
        if !dirs.contains(&user_dir) {
            dirs.push(user_dir);
        }
    }
    dirs
}

pub fn user_locales_dir() -> Option<PathBuf> {
    std::env::var("APPDATA")
        .ok()
        .map(|appdata| PathBuf::from(appdata).join("OpenATKHUB").join("locales"))
}

fn build_registry_from_dirs(dirs: &[PathBuf]) -> LocaleRegistry {
    let base_strings = baseline_strings_value();
    let mut map = HashMap::new();

    if let Ok(ko) = parse_locale_json(BUILTIN_KO_JSON, Some("ko"), &base_strings) {
        map.insert(ko.meta.code.clone(), ko);
    }
    if let Ok(en) = parse_locale_json(BUILTIN_EN_JSON, Some("en"), &base_strings) {
        map.insert(en.meta.code.clone(), en);
    }

    for dir in dirs {
        load_locales_from_dir(dir, &base_strings, &mut map);
    }

    let mut ordered: Vec<LocaleMeta> = map.values().map(|l| l.meta.clone()).collect();
    ordered.sort_by(|a, b| {
        let rank = |c: &str| match c {
            "ko" => 0,
            "en" => 1,
            _ => 2,
        };
        rank(&a.code)
            .cmp(&rank(&b.code))
            .then_with(|| a.code.cmp(&b.code))
    });

    LocaleRegistry {
        by_code: map,
        ordered,
    }
}

fn registry() -> &'static RwLock<LocaleRegistry> {
    REGISTRY.get_or_init(|| RwLock::new(build_registry_from_dirs(&locale_search_dirs())))
}

pub fn reload_locales() {
    let fresh = build_registry_from_dirs(&locale_search_dirs());
    if let Ok(mut guard) = registry().write() {
        *guard = fresh;
    }
}

pub fn available_locales() -> Vec<LocaleMeta> {
    registry()
        .read()
        .map(|r| r.ordered.clone())
        .unwrap_or_default()
}

pub fn locale_name(code: &str) -> String {
    let norm = normalize_code(code);
    if let Ok(guard) = registry().read() {
        if let Some(loc) = guard.by_code.get(&norm) {
            return loc.meta.name.clone();
        }
    }
    norm
}

pub fn strings(code: &str) -> Arc<Strings> {
    let norm = normalize_code(code);
    let guard = registry().read().unwrap();
    if let Some(loc) = guard.by_code.get(&norm) {
        return Arc::clone(&loc.strings);
    }
    if let Some(loc) = guard.by_code.get(DEFAULT_LANGUAGE_CODE) {
        return Arc::clone(&loc.strings);
    }
    if let Some(loc) = guard.by_code.get("en") {
        return Arc::clone(&loc.strings);
    }
    Arc::clone(&guard.by_code.values().next().unwrap().strings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_builtin_locales_loaded() {
        let locales = available_locales();
        assert!(locales.iter().any(|l| l.code == "ko" && l.name == "한국어"));
        assert!(locales.iter().any(|l| l.code == "en" && l.name == "English"));
    }

    #[test]
    fn test_normalize_legacy_language_codes() {
        assert_eq!(normalize_code("Korean"), "ko");
        assert_eq!(normalize_code("korean"), "ko");
        assert_eq!(normalize_code("English"), "en");
        assert_eq!(normalize_code("ja"), "ja");
        assert_eq!(normalize_code(""), "ko");
    }

    #[test]
    fn test_partial_external_json_falls_back_to_english() {
        let base = baseline_strings_value();
        let partial = r#"{
            "code": "ja",
            "name": "日本語",
            "strings": {
                "tab_devices": "デバイス / バッテリー",
                "btn_refresh": "更新"
            }
        }"#;
        let loc = parse_locale_json(partial, None, &base).unwrap();
        assert_eq!(loc.meta.code, "ja");
        assert_eq!(loc.meta.name, "日本語");
        assert_eq!(loc.strings.tab_devices, "デバイス / バッテリー");
        assert_eq!(loc.strings.btn_refresh, "更新");
        // Unspecified keys fall back cleanly to English baseline
        assert_eq!(loc.strings.tab_mouse, "Mouse");
    }

    #[test]
    fn test_external_locale_directory_adds_and_overrides() {
        let temp_dir = std::env::temp_dir().join(format!(
            "openatkhub_locale_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        fs::write(
            temp_dir.join("ja.json"),
            r#"{"code":"ja","name":"日本語","strings":{"btn_refresh":"更新"}}"#,
        )
        .unwrap();

        let reg = build_registry_from_dirs(&[temp_dir.clone()]);
        assert!(reg.by_code.contains_key("ja"));
        assert_eq!(reg.by_code["ja"].strings.btn_refresh, "更新");
        assert_eq!(reg.by_code["ja"].strings.tab_settings, "Alerts / App");

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_template_formatting_no_recursive_substitution() {
        let s = strings("en");
        assert_eq!(s.fmt1(&s.status_devices_connected_tpl, &3), "3 device(s) connected");
        assert_eq!(
            s.fmt2(&s.status_auto_switched_tpl, &"Game {1}", &2),
            "Auto-switched: Game {1} → Profile 2"
        );
    }
}
