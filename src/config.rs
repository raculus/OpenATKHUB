use crate::i18n::{normalize_code, DEFAULT_LANGUAGE_CODE};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileRule {
    pub name: String,
    /// Executable filename (e.g. "VALORANT-Win64-Shipping.exe") or full/partial path.
    pub match_exe: String,
    /// Optional Compx mouse onboard profile index (0..=3).
    pub mouse_profile: Option<u8>,
    /// Optional Bolutek headset EQ mode (0=Game1, 1=Game2, 2=Custom).
    pub headset_eq: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatteryAlertConfig {
    pub enabled: bool,
    /// Alert when battery <= threshold (%).
    pub threshold: u8,
    /// Minimum drop (%) before sending another notification.
    pub level_span: u8,
    /// Polling interval in seconds.
    pub poll_interval_secs: u64,
}

impl Default for BatteryAlertConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold: 20,
            level_span: 5,
            poll_interval_secs: 60,
        }
    }
}

pub const WEB_DRIVER_URL: &str = "https://hub.atk.pro/";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Auto,
    Light,
    Dark,
}

fn default_language() -> String {
    DEFAULT_LANGUAGE_CODE.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default)]
    pub use_web_driver: bool,
    #[serde(default)]
    pub suppress_web_driver_warning: bool,
    pub auto_profile_enabled: bool,
    /// Default mouse profile (0..=3) restored when no rule matches.
    pub default_mouse_profile: u8,
    /// Default headset EQ (0=Game1, 1=Game2, 2=Custom), optional.
    pub default_headset_eq: Option<u8>,
    /// Debounce delay (ms) after foreground window changes (ATK HUB uses 300ms).
    pub debounce_ms: u64,
    pub rules: Vec<ProfileRule>,
    pub battery_alert: BatteryAlertConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            language: default_language(),
            theme: ThemeMode::Auto,
            use_web_driver: false,
            suppress_web_driver_warning: false,
            auto_profile_enabled: true,
            default_mouse_profile: 0,
            default_headset_eq: None,
            debounce_ms: 300,
            rules: Vec::new(),
            battery_alert: BatteryAlertConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        if let Ok(appdata) = std::env::var("APPDATA") {
            PathBuf::from(appdata).join("OpenATKHUB").join("config.toml")
        } else {
            PathBuf::from("open-atk-hub.toml")
        }
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(text) = fs::read_to_string(&path) {
            if let Ok(mut cfg) = toml::from_str::<AppConfig>(&text) {
                cfg.language = normalize_code(&cfg.language);
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Failed to create config dir: {e}"))?;
        }
        let toml_str = toml::to_string_pretty(self).map_err(|e| format!("TOML serialize failed: {e}"))?;
        fs::write(&path, toml_str).map_err(|e| format!("Failed to write {}: {e}", path.display()))
    }

    /// Match a foreground process full path against configured rules.
    pub fn match_rule(&self, exe_path: &str) -> Option<&ProfileRule> {
        let lower_path = exe_path.to_ascii_lowercase();
        let lower_name = Path::new(exe_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(exe_path)
            .to_ascii_lowercase();

        self.rules.iter().find(|r| {
            let pat = r.match_exe.trim().to_ascii_lowercase();
            if pat.is_empty() {
                return false;
            }
            if pat.contains('\\') || pat.contains('/') {
                lower_path.contains(&pat)
            } else {
                let pat_stem = pat.strip_suffix(".exe").unwrap_or(&pat);
                let name_stem = lower_name.strip_suffix(".exe").unwrap_or(&lower_name);
                lower_name == pat || name_stem == pat_stem
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_deserializes_without_language_field() {
        let legacy_toml = r#"
auto_profile_enabled = true
default_mouse_profile = 1
debounce_ms = 300
rules = []

[battery_alert]
enabled = true
threshold = 20
level_span = 5
poll_interval_secs = 60
"#;
        let cfg: AppConfig = toml::from_str(legacy_toml).unwrap();
        assert_eq!(cfg.language, "ko");
        assert_eq!(cfg.theme, ThemeMode::Auto);
        assert!(!cfg.use_web_driver);
        assert!(!cfg.suppress_web_driver_warning);
    }

    #[test]
    fn test_config_roundtrip_theme_mode() {
        let mut cfg = AppConfig::default();
        cfg.theme = ThemeMode::Dark;
        let toml_str = toml::to_string_pretty(&cfg).unwrap();
        let parsed: AppConfig = toml::from_str(&toml_str).unwrap();
        assert_eq!(parsed.theme, ThemeMode::Dark);
    }

    #[test]
    fn test_config_roundtrip_web_driver_flags() {
        let mut cfg = AppConfig::default();
        cfg.use_web_driver = true;
        cfg.suppress_web_driver_warning = true;
        let toml_str = toml::to_string_pretty(&cfg).unwrap();
        let parsed: AppConfig = toml::from_str(&toml_str).unwrap();
        assert!(parsed.use_web_driver);
        assert!(parsed.suppress_web_driver_warning);
    }

    #[test]
    fn test_config_roundtrip_custom_json_locale_code() {
        let mut cfg = AppConfig::default();
        cfg.language = "ja".to_string();
        let toml_str = toml::to_string_pretty(&cfg).unwrap();
        let parsed: AppConfig = toml::from_str(&toml_str).unwrap();
        assert_eq!(parsed.language, "ja");
    }
}
