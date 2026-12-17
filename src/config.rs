use crate::i18n::{normalize_code, DEFAULT_LANGUAGE_CODE};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(from = "RawProfileRule")]
pub struct ProfileRule {
    pub name: String,
    /// Executable filenames (e.g. "VALORANT-Win64-Shipping.exe") or full/partial paths.
    pub match_exes: Vec<String>,
    /// Optional Compx mouse onboard profile index (0..=3).
    pub mouse_profile: Option<u8>,
    /// Optional Bolutek headset EQ mode (0=Music, 1=Game, 2=Custom).
    pub headset_eq: Option<u8>,
}

#[derive(Deserialize)]
struct RawProfileRule {
    name: String,
    #[serde(default)]
    match_exe: Option<String>,
    #[serde(default)]
    match_exes: Vec<String>,
    #[serde(default)]
    mouse_profile: Option<u8>,
    #[serde(default)]
    headset_eq: Option<u8>,
}

impl From<RawProfileRule> for ProfileRule {
    fn from(raw: RawProfileRule) -> Self {
        let mut match_exes = Vec::new();
        for exe in raw.match_exes {
            push_unique_exe(&mut match_exes, &exe);
        }
        if let Some(legacy) = raw.match_exe {
            for exe in parse_exe_entries(&legacy) {
                push_unique_exe(&mut match_exes, &exe);
            }
        }
        Self {
            name: raw.name,
            match_exes,
            mouse_profile: raw.mouse_profile,
            headset_eq: raw.headset_eq,
        }
    }
}

/// Split raw text (comma, semicolon, or newline separated) into deduplicated executable patterns.
pub fn parse_exe_entries(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split([',', ';', '\r', '\n']) {
        push_unique_exe(&mut out, part);
    }
    out
}

/// Trim and append `candidate` to `list` if non-empty and not already present (case-insensitive).
pub fn push_unique_exe(list: &mut Vec<String>, candidate: &str) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return false;
    }
    if list.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
        return false;
    }
    list.push(trimmed.to_string());
    true
}

/// Merge all entries from `src` into `dst` without case-insensitive duplicates.
pub fn merge_unique_exes(dst: &mut Vec<String>, src: impl IntoIterator<Item = String>) {
    for exe in src {
        push_unique_exe(dst, &exe);
    }
}

fn exe_pattern_matches(raw_pat: &str, lower_path: &str, lower_name: &str) -> bool {
    let pat = raw_pat.trim().to_ascii_lowercase();
    if pat.is_empty() {
        return false;
    }
    if pat.contains('\\') || pat.contains('/') {
        let norm_pat = pat.replace('/', "\\");
        !norm_pat.is_empty() && lower_path.contains(&norm_pat)
    } else {
        let pat_stem = pat.strip_suffix(".exe").unwrap_or(&pat);
        let name_stem = lower_name.strip_suffix(".exe").unwrap_or(lower_name);
        !pat_stem.is_empty() && (lower_name == pat || name_stem == pat_stem)
    }
}

impl ProfileRule {
    pub fn matches_exe(&self, exe_path: &str) -> bool {
        let lower_path = exe_path.to_ascii_lowercase().replace('/', "\\");
        let lower_name = Path::new(exe_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(exe_path)
            .to_ascii_lowercase();
        if lower_name.is_empty() && lower_path.is_empty() {
            return false;
        }
        self.match_exes
            .iter()
            .any(|pat| exe_pattern_matches(pat, &lower_path, &lower_name))
    }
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
    /// Default headset EQ (0=Music, 1=Game, 2=Custom), optional.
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
                cfg.normalize_rules();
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

    /// Consolidate legacy rules that share the same profile name (case-insensitive)
    /// and identical device settings into one rule with multiple processes.
    pub fn normalize_rules(&mut self) {
        let mut merged: Vec<ProfileRule> = Vec::with_capacity(self.rules.len());
        for mut rule in std::mem::take(&mut self.rules) {
            rule.name = rule.name.trim().to_string();
            let mut deduped = Vec::new();
            merge_unique_exes(&mut deduped, rule.match_exes);
            rule.match_exes = deduped;
            if rule.match_exes.is_empty() {
                continue;
            }
            if let Some(existing) = merged.iter_mut().find(|r| {
                r.name.eq_ignore_ascii_case(&rule.name)
                    && r.mouse_profile == rule.mouse_profile
                    && r.headset_eq == rule.headset_eq
            }) {
                merge_unique_exes(&mut existing.match_exes, rule.match_exes);
            } else {
                merged.push(rule);
            }
        }
        self.rules = merged;
    }

    /// Match a foreground process full path against configured rules.
    pub fn match_rule(&self, exe_path: &str) -> Option<&ProfileRule> {
        self.rules.iter().find(|r| r.matches_exe(exe_path))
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

    #[test]
    fn test_legacy_single_match_exe_deserializes_and_matches() {
        let legacy_toml = r#"
auto_profile_enabled = true
default_mouse_profile = 0
debounce_ms = 300

[[rules]]
name = "Valorant"
match_exe = "VALORANT-Win64-Shipping.exe"
mouse_profile = 1

[battery_alert]
enabled = true
threshold = 20
level_span = 5
poll_interval_secs = 60
"#;
        let cfg: AppConfig = toml::from_str(legacy_toml).unwrap();
        assert_eq!(cfg.rules.len(), 1);
        assert_eq!(cfg.rules[0].match_exes, vec!["VALORANT-Win64-Shipping.exe"]);
        assert_eq!(
            cfg.match_rule(r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe")
                .map(|r| r.name.as_str()),
            Some("Valorant")
        );
    }

    #[test]
    fn test_multi_process_rule_roundtrip_and_matching() {
        let mut cfg = AppConfig::default();
        cfg.rules.push(ProfileRule {
            name: "FPS".to_string(),
            match_exes: vec![
                "overwatch".to_string(),
                "apex.exe".to_string(),
                r"steamapps\common\cs2\cs2.exe".to_string(),
            ],
            mouse_profile: Some(2),
            headset_eq: Some(1),
        });

        let toml_str = toml::to_string_pretty(&cfg).unwrap();
        let parsed: AppConfig = toml::from_str(&toml_str).unwrap();

        assert_eq!(
            parsed.match_rule(r"C:\Program Files (x86)\Overwatch\_retail_\Overwatch.exe").map(|r| r.name.as_str()),
            Some("FPS")
        );
        assert_eq!(
            parsed.match_rule(r"D:\Games\Apex\apex.exe").map(|r| r.name.as_str()),
            Some("FPS")
        );
        assert_eq!(
            parsed.match_rule(r"D:/Steam/steamapps/common/cs2/cs2.exe").map(|r| r.name.as_str()),
            Some("FPS")
        );
        assert!(parsed.match_rule(r"C:\Windows\notepad.exe").is_none());
        assert!(parsed.match_rule("").is_none());
    }

    #[test]
    fn test_normalize_rules_merges_same_name_and_settings() {
        let mut cfg = AppConfig::default();
        cfg.rules = vec![
            ProfileRule {
                name: "FPS".to_string(),
                match_exes: vec!["overwatch".to_string()],
                mouse_profile: Some(1),
                headset_eq: Some(1),
            },
            ProfileRule {
                name: " fps ".to_string(),
                match_exes: vec!["apex".to_string(), "OVERWATCH".to_string()],
                mouse_profile: Some(1),
                headset_eq: Some(1),
            },
            ProfileRule {
                name: "FPS".to_string(),
                match_exes: vec!["pubg".to_string()],
                mouse_profile: Some(2),
                headset_eq: Some(1),
            },
        ];

        cfg.normalize_rules();
        assert_eq!(cfg.rules.len(), 2);
        assert_eq!(cfg.rules[0].name, "FPS");
        assert_eq!(cfg.rules[0].match_exes, vec!["overwatch", "apex"]);
        assert_eq!(cfg.rules[1].match_exes, vec!["pubg"]);
    }

    #[test]
    fn test_parse_exe_entries_deduplicates_case_insensitively() {
        let entries = parse_exe_entries("overwatch, apex; OVERWATCH\n valorant.exe , ");
        assert_eq!(entries, vec!["overwatch", "apex", "valorant.exe"]);
    }
}
