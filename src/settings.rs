use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
};

use crate::logging::{app_data_dir, app_log};

pub const VALID_RATES: [i32; 6] = [125, 500, 1000, 2000, 4000, 8000];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    pub refresh_seconds: u32,
    pub auto_start: bool,
    pub show_percent_in_tray: bool,
    pub check_updates: bool,
    pub last_update_check: String,
    pub dpi_stages: [i32; 6],
    pub active_dpi_index: usize,
    pub rate_hz: i32,
    pub theme_mode: String,
    pub low_battery_alert: bool,
    pub alert_threshold: i32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            refresh_seconds: 30,
            auto_start: false,
            show_percent_in_tray: true,
            check_updates: true,
            last_update_check: String::new(),
            dpi_stages: [400, 800, 1600, 3200, 6400, 26000],
            active_dpi_index: 2,
            rate_hz: 1000,
            theme_mode: "system".to_string(),
            low_battery_alert: true,
            alert_threshold: 30,
        }
    }
}

impl AppSettings {
    pub fn normalize(&mut self) {
        self.refresh_seconds = self.refresh_seconds.clamp(5, 900);
        if self
            .dpi_stages
            .iter()
            .any(|&v| !(100..=42000).contains(&v) || v % 10 != 0)
        {
            self.dpi_stages = [400, 800, 1600, 3200, 6400, 26000];
        }
        self.active_dpi_index = self.active_dpi_index.min(5);
        if !VALID_RATES.contains(&self.rate_hz) {
            self.rate_hz = 1000;
        }
        if !matches!(self.theme_mode.as_str(), "system" | "light" | "dark") {
            self.theme_mode = "system".to_string();
        }
        self.alert_threshold = self.alert_threshold.clamp(5, 60);
    }

    pub fn settings_path() -> PathBuf {
        let target = app_data_dir().join("settings.json");
        if !target.exists() {
            if let Some(base) = std::env::var_os("LOCALAPPDATA") {
                let legacy = PathBuf::from(base).join("A7Battery").join("settings.json");
                if legacy.exists() && fs::copy(&legacy, &target).is_ok() {
                    app_log(&format!(
                        "已迁移旧配置: {} -> {}",
                        legacy.display(),
                        target.display()
                    ));
                }
            }
        }
        target
    }

    pub fn load() -> Self {
        let path = Self::settings_path();
        let mut s = fs::read_to_string(&path)
            .ok()
            .and_then(|txt| {
                serde_json::from_str::<AppSettings>(txt.trim_start_matches('\u{feff}')).ok()
            })
            .unwrap_or_default();
        s.normalize();
        s
    }

    pub fn save(&self) {
        let path = Self::settings_path();
        let _ = Self::save_to_path(self, &path);
    }

    pub fn save_to_path(&self, target: &Path) -> std::io::Result<()> {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = target.with_extension("json.tmp");
        {
            let mut file = File::create(&tmp)?;
            let payload = serde_json::to_vec_pretty(self)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            file.write_all(&payload)?;
            file.sync_all()?;
        }
        let src_w: Vec<u16> = tmp.as_os_str().encode_wide().chain(Some(0)).collect();
        let dst_w: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
        let ok = unsafe {
            MoveFileExW(
                PCWSTR(src_w.as_ptr()),
                PCWSTR(dst_w.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok.is_err() {
            fs::rename(&tmp, target)?;
        }
        Ok(())
    }

    pub fn effective_dark(&self) -> bool {
        match self.theme_mode.as_str() {
            "dark" => true,
            "light" => false,
            _ => is_system_dark_mode(),
        }
    }
}

pub fn is_system_dark_mode() -> bool {
    read_personalize_dword("AppsUseLightTheme") == Some(0)
}

pub fn is_taskbar_light_mode() -> bool {
    read_personalize_dword("SystemUsesLightTheme")
        .map(|v| v != 0)
        .unwrap_or(false)
}

fn read_personalize_dword(name: &str) -> Option<u32> {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return None;
        }
        let val_name = HSTRING::from(name);
        let mut data = 0u32;
        let mut data_len = std::mem::size_of::<u32>() as u32;
        let res = RegQueryValueExW(
            hkey,
            &val_name,
            None,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut data_len),
        );
        let _ = RegCloseKey(hkey);
        res.is_ok().then_some(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_normalizes_all_bounds() {
        let mut s = AppSettings {
            refresh_seconds: 0,
            dpi_stages: [11781, 800, 1600, 3200, 6400, 26000],
            active_dpi_index: 99,
            rate_hz: 777,
            theme_mode: "neon".into(),
            alert_threshold: 95,
            ..Default::default()
        };
        s.normalize();
        assert_eq!(s.refresh_seconds, 5);
        assert_eq!(s.dpi_stages, [400, 800, 1600, 3200, 6400, 26000]);
        assert_eq!(s.active_dpi_index, 5);
        assert_eq!(s.rate_hz, 1000);
        assert_eq!(s.theme_mode, "system");
        assert_eq!(s.alert_threshold, 60);
    }

    #[test]
    fn backward_compatible_json_and_atomic_save() {
        let legacy_json = r#"{"refreshSeconds":15,"rateHz":2000,"themeMode":"dark","unknownKey":true}"#;
        let mut parsed: AppSettings = serde_json::from_str(legacy_json).unwrap();
        parsed.normalize();
        assert_eq!(parsed.refresh_seconds, 15);
        assert_eq!(parsed.rate_hz, 2000);
        assert_eq!(parsed.theme_mode, "dark");
        assert_eq!(parsed.dpi_stages[2], 1600);

        let temp_file = std::env::temp_dir().join("mchose_test_settings.json");
        parsed.save_to_path(&temp_file).unwrap();
        let roundtrip: AppSettings =
            serde_json::from_str(&fs::read_to_string(&temp_file).unwrap()).unwrap();
        assert_eq!(roundtrip, parsed);
        let _ = fs::remove_file(&temp_file);
    }
}
