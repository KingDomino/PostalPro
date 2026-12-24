//! Persistent application configuration stored in `%APPDATA%\PostalPro\config.json`
//! (with automatic read fallback to legacy `%APPDATA%\QR Hub\config.json` and
//! `%APPDATA%\PostalAnnexQRScanner\config.json`).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use directories::BaseDirs;
use serde::{Deserialize, Serialize};

/// Default GitHub repository used for architecture-aware auto-updates.
pub const DEFAULT_GITHUB_REPO: &str = "KingDomino/PostalPro";

const LEGACY_QR_HUB_REPO: &str = "KingDomino/Postal-Annex-QR-Hub";

const CONFIG_DIR_NAME: &str = "PostalPro";
const LEGACY_QR_HUB_CONFIG_DIR_NAME: &str = "QR Hub";
const LEGACY_CONFIG_DIR_NAME: &str = "PostalAnnexQRScanner";
const CONFIG_FILENAME: &str = "config.json";

/// Persistent user configuration matching `SPEC.md` §6.3.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub printer_name: Option<String>,
    pub auto_print_on_scan: bool,
    pub force_4x6_devmode: bool,
    pub qr_size_inches: f32,
    pub label_width_inches: f32,
    pub label_height_inches: f32,
    pub offset_x_mm: f32,
    pub offset_y_mm: f32,
    pub auto_check_updates: bool,
    pub update_channel: UpdateChannel,
    pub github_repo: String,
    pub last_seen_version: Option<String>,
    pub postalmate: PostalMateConfig,
}

/// Settings for PostalMate (`PM_Win.exe`) and PMTools (`PMTools.exe`) integration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PostalMateConfig {
    pub enabled: bool,
    pub show_dropoff_hud: bool,
    pub show_dropoff_qr_alias_button: bool,
    pub show_other_activities_settings_button: bool,
    pub show_pmtools_check_all_button: bool,
    pub auto_skip_email_receipt: bool,
    pub auto_dismiss_ups_ap_error: bool,
    pub auto_check_ship_to_customer_only: bool,
    pub auto_inject_dropoff: bool,
    pub auto_set_ups_carrier: bool,
    pub intercept_qr_in_postalmate: bool,
    pub return_focus_after_scan: bool,
    pub hud_offset_x: i32,
    pub hud_offset_y: i32,
    pub qr_alias_offset_x: i32,
    pub qr_alias_offset_y: i32,
    pub pmtools_check_all_offset_x: i32,
    pub pmtools_check_all_offset_y: i32,
    pub carrier_col_start: f32,
    pub carrier_col_end: f32,
}

impl Default for PostalMateConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            show_dropoff_hud: true,
            show_dropoff_qr_alias_button: true,
            show_other_activities_settings_button: true,
            show_pmtools_check_all_button: true,
            auto_skip_email_receipt: true,
            auto_dismiss_ups_ap_error: true,
            auto_check_ship_to_customer_only: true,
            auto_inject_dropoff: true,
            auto_set_ups_carrier: true,
            intercept_qr_in_postalmate: true,
            return_focus_after_scan: false,
            hud_offset_x: 0,
            hud_offset_y: 0,
            qr_alias_offset_x: 0,
            qr_alias_offset_y: 0,
            pmtools_check_all_offset_x: 0,
            pmtools_check_all_offset_y: 0,
            carrier_col_start: 0.565,
            carrier_col_end: 0.855,
        }
    }
}

/// Which GitHub releases the auto-updater follows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    /// Full releases only (every store PC).
    #[default]
    Stable,
    /// Also pre-releases such as `v2.1.0-test.1` (for testing before promoting to stable).
    Test,
}

/// Result of loading the config from disk.
#[derive(Debug, Default)]
pub struct LoadedConfig {
    pub config: AppConfig,
    /// A config file (current or legacy) was present on disk.
    pub existed: bool,
    /// Set when an existing file could not be read and defaults were used instead.
    pub warning: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            printer_name: None,
            auto_print_on_scan: true,
            force_4x6_devmode: true,
            qr_size_inches: 3.125,
            label_width_inches: 4.0,
            label_height_inches: 6.0,
            offset_x_mm: 0.0,
            offset_y_mm: 0.0,
            auto_check_updates: true,
            update_channel: UpdateChannel::Stable,
            github_repo: DEFAULT_GITHUB_REPO.to_string(),
            last_seen_version: None,
            postalmate: PostalMateConfig::default(),
        }
    }
}

/// Resolves the platform configuration directory:
/// - Windows: `%APPDATA%\PostalPro`
/// - macOS / Linux: standard user config directory + `PostalPro`
pub fn config_dir() -> Option<PathBuf> {
    BaseDirs::new().map(|b| b.config_dir().join(CONFIG_DIR_NAME))
}

/// Resolves the platform config file path:
/// - Windows: `%APPDATA%\PostalPro\config.json`
/// - macOS / Linux: standard user config directory + `PostalPro/config.json`
pub fn config_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join(CONFIG_FILENAME))
}

fn legacy_qr_hub_config_path() -> Option<PathBuf> {
    BaseDirs::new().map(|b| {
        b.config_dir()
            .join(LEGACY_QR_HUB_CONFIG_DIR_NAME)
            .join(CONFIG_FILENAME)
    })
}

fn legacy_config_path() -> Option<PathBuf> {
    BaseDirs::new().map(|b| {
        b.config_dir()
            .join(LEGACY_CONFIG_DIR_NAME)
            .join(CONFIG_FILENAME)
    })
}

impl AppConfig {
    /// Loads configuration from [`config_path`] (or legacy `QR Hub/config.json` /
    /// `PostalAnnexQRScanner/config.json` if the new path does not exist yet),
    /// returning `(config, existed_on_disk)`.
    pub fn load_with_existing_flag() -> LoadedConfig {
        let primary = config_path();
        let legacy_qr_hub = legacy_qr_hub_config_path();
        let legacy_oldest = legacy_config_path();
        let fallback = legacy_qr_hub
            .as_deref()
            .filter(|p| p.exists())
            .or(legacy_oldest.as_deref());
        let mut loaded = Self::load_with_fallback(primary.as_deref(), fallback);
        if loaded
            .config
            .github_repo
            .trim()
            .eq_ignore_ascii_case(LEGACY_QR_HUB_REPO)
        {
            loaded.config.github_repo = DEFAULT_GITHUB_REPO.to_string();
        }
        loaded
    }

    /// Loads from `primary` if it exists on disk, otherwise from `legacy` if it exists.
    /// `existed` is true if either file was present on disk.
    ///
    /// An unreadable file falls back to defaults, but is first renamed to `*.bad` so the
    /// next save cannot destroy it, and a `warning` is returned for the UI to show.
    pub fn load_with_fallback(primary: Option<&Path>, legacy: Option<&Path>) -> LoadedConfig {
        let Some(path) = primary
            .filter(|p| p.exists())
            .or_else(|| legacy.filter(|p| p.exists()))
        else {
            return LoadedConfig::default();
        };
        match Self::load_from(path) {
            Ok(config) => LoadedConfig {
                config,
                existed: true,
                warning: None,
            },
            Err(err) => {
                let mut backup = path.as_os_str().to_os_string();
                backup.push(".bad");
                let _ = fs::rename(path, &backup);
                LoadedConfig {
                    config: Self::default(),
                    existed: true,
                    warning: Some(format!(
                        "Settings were reset because they could not be read ({err}). The old file was kept as {}.",
                        Path::new(&backup).display()
                    )),
                }
            }
        }
    }

    /// Loads configuration from a specific JSON file path.
    pub fn load_from(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read config {}: {e}", path.display()))?;
        serde_json::from_str(&raw)
            .map_err(|e| format!("Failed to parse config {}: {e}", path.display()))
    }

    /// Saves the configuration to the default [`config_path`], creating parent directories.
    pub fn save(&self) -> Result<PathBuf, String> {
        let path = config_path()
            .ok_or_else(|| "Could not determine user configuration directory".to_string())?;
        self.save_to(&path)?;
        Ok(path)
    }

    /// Saves the configuration as pretty-printed JSON to a specific file path.
    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "Failed to create config directory {}: {e}",
                    parent.display()
                )
            })?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize config: {e}"))?;
        // Write a sibling temp file and rename over the target, so a crash mid-write can
        // never leave a truncated config.json (which would silently reset calibration).
        // sync_all makes the data durable before the rename, so a power cut cannot leave an
        // empty file; the PID keeps two running instances from sharing one temp file.
        let mut tmp = path.as_os_str().to_os_string();
        tmp.push(format!(".{}.tmp", std::process::id()));
        let tmp = PathBuf::from(tmp);
        fs::File::create(&tmp)
            .and_then(|mut file| {
                file.write_all(json.as_bytes())?;
                file.sync_all()
            })
            .and_then(|()| fs::rename(&tmp, path))
            .map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("Failed to write config {}: {e}", path.display())
            })
    }

    /// Returns the trimmed active printer name, or `None` if unconfigured or blank.
    pub fn active_printer(&self) -> Option<&str> {
        self.printer_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_json_defaults_missing_fields() {
        let partial = r#"{"printer_name": "ZDesigner GK420d", "offset_x_mm": 1.5}"#;
        let cfg: AppConfig = serde_json::from_str(partial).expect("should parse partial JSON");
        assert_eq!(cfg.active_printer(), Some("ZDesigner GK420d"));
        assert!(cfg.auto_print_on_scan);
        assert!(cfg.force_4x6_devmode);
        assert!((cfg.qr_size_inches - 3.125).abs() < 1e-6);
        assert!((cfg.label_width_inches - 4.0).abs() < 1e-6);
        assert!((cfg.label_height_inches - 6.0).abs() < 1e-6);
        assert!((cfg.offset_x_mm - 1.5).abs() < 1e-6);
        assert!((cfg.offset_y_mm - 0.0).abs() < 1e-6);
        assert!(cfg.auto_check_updates);
        assert_eq!(cfg.github_repo, DEFAULT_GITHUB_REPO);
        assert_eq!(cfg.last_seen_version, None);
    }

    #[test]
    fn last_seen_version_roundtrips_and_defaults_to_none() {
        let with_ver = r#"{"last_seen_version": "2.0.2"}"#;
        let parsed: AppConfig = serde_json::from_str(with_ver).expect("should parse version");
        assert_eq!(parsed.last_seen_version.as_deref(), Some("2.0.2"));

        let serialized = serde_json::to_string(&parsed).expect("should serialize");
        let reparsed: AppConfig = serde_json::from_str(&serialized).expect("should reparse");
        assert_eq!(reparsed.last_seen_version.as_deref(), Some("2.0.2"));

        let omitted: AppConfig = serde_json::from_str("{}").expect("should parse empty object");
        assert_eq!(omitted.last_seen_version, None);
        // Configs from older versions have no channel and must stay on Stable.
        assert_eq!(omitted.update_channel, UpdateChannel::Stable);
        let test: AppConfig = serde_json::from_str(r#"{"update_channel":"test"}"#).unwrap();
        assert_eq!(test.update_channel, UpdateChannel::Test);
    }

    #[test]
    fn save_and_load_roundtrip_on_disk() {
        let mut dir = std::env::temp_dir();
        dir.push(format!("qr_hub_cfg_test_{}", std::process::id()));
        let path = dir.join("nested").join("config.json");

        let cfg = AppConfig {
            printer_name: Some("Zebra ZD421".to_string()),
            auto_print_on_scan: false,
            force_4x6_devmode: true,
            qr_size_inches: 2.75,
            label_width_inches: 4.0,
            label_height_inches: 6.0,
            offset_x_mm: -1.0,
            offset_y_mm: 2.5,
            auto_check_updates: false,
            update_channel: UpdateChannel::Test,
            github_repo: "Example/Repo".to_string(),
            last_seen_version: Some("2.0.2".to_string()),
            postalmate: PostalMateConfig {
                auto_skip_email_receipt: false,
                hud_offset_x: 12,
                ..Default::default()
            },
        };

        cfg.save_to(&path).expect("save_to should succeed");
        let loaded = AppConfig::load_from(&path).expect("load_from should succeed");
        assert_eq!(loaded, cfg);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_with_fallback_migrates_legacy_and_prefers_primary() {
        let mut dir = std::env::temp_dir();
        dir.push(format!("qr_hub_cfg_migration_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let primary = dir.join("QR Hub").join("config.json");
        let legacy = dir.join("PostalAnnexQRScanner").join("config.json");

        // Neither exists -> default, existed = false
        let LoadedConfig {
            config: cfg,
            existed,
            ..
        } = AppConfig::load_with_fallback(Some(&primary), Some(&legacy));
        assert!(!existed);
        assert_eq!(cfg, AppConfig::default());

        // Legacy exists -> loads legacy printer calibration, existed = true
        let legacy_cfg = AppConfig {
            printer_name: Some("ZDesigner GK420d".to_string()),
            offset_x_mm: 2.25,
            ..Default::default()
        };
        legacy_cfg.save_to(&legacy).expect("save legacy");
        let LoadedConfig {
            config: cfg,
            existed,
            ..
        } = AppConfig::load_with_fallback(Some(&primary), Some(&legacy));
        assert!(existed);
        assert_eq!(cfg, legacy_cfg);

        // Both exist -> primary takes precedence over legacy
        let primary_cfg = AppConfig {
            printer_name: Some("Zebra ZD421".to_string()),
            last_seen_version: Some("2.0.2".to_string()),
            ..Default::default()
        };
        primary_cfg.save_to(&primary).expect("save primary");
        let LoadedConfig {
            config: cfg,
            existed,
            ..
        } = AppConfig::load_with_fallback(Some(&primary), Some(&legacy));
        assert!(existed);
        assert_eq!(cfg, primary_cfg);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_dir_and_path_use_postalpro_folder() {
        let dir = config_dir().expect("config_dir should resolve");
        let path = config_path().expect("config_path should resolve");
        assert_eq!(dir.file_name().unwrap(), "PostalPro");
        assert_eq!(path, dir.join("config.json"));
    }

    #[test]
    fn blank_printer_name_treated_as_unconfigured() {
        let cfg = AppConfig {
            printer_name: Some("   ".to_string()),
            ..Default::default()
        };
        assert_eq!(cfg.active_printer(), None);
    }

    #[test]
    fn legacy_quick_dropoff_fields_are_ignored_cleanly() {
        let old_json = r#"{
            "postalmate": {
                "enabled": true,
                "show_quick_dropoff_button": true,
                "quick_dropoff_offset_x": 42,
                "quick_dropoff_offset_y": -10,
                "show_dropoff_queue_button": true,
                "auto_submit_queued_dropoffs": true,
                "dropoff_queue_offset_x": 12,
                "dropoff_queue_offset_y": -4,
                "hud_offset_x": 7
            }
        }"#;
        let cfg: AppConfig =
            serde_json::from_str(old_json).expect("legacy mid-shipment fields should be ignored");
        assert!(cfg.postalmate.enabled);
        assert_eq!(cfg.postalmate.hud_offset_x, 7);
    }

    #[test]
    fn corrupt_config_is_kept_as_bad_and_reported() {
        let dir =
            std::env::temp_dir().join(format!("qr_hub_cfg_corrupt_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let primary = dir.join("config.json");
        fs::write(&primary, "{ not json").unwrap();

        let loaded = AppConfig::load_with_fallback(Some(&primary), None);
        assert!(loaded.existed);
        assert_eq!(loaded.config, AppConfig::default());
        assert!(loaded.warning.is_some());
        assert!(!primary.exists());
        assert_eq!(
            fs::read_to_string(dir.join("config.json.bad")).unwrap(),
            "{ not json"
        );

        // Saving afterwards leaves no stray temp files behind.
        loaded.config.save_to(&primary).unwrap();
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
