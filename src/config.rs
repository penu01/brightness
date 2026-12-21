use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};

const AUTOSTART_REG_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const AUTOSTART_VALUE_NAME: &str = "LumaControl";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrightnessRange {
    pub min: u32,
    pub max: u32,
}

impl Default for BrightnessRange {
    fn default() -> Self {
        Self { min: 0, max: 100 }
    }
}

impl BrightnessRange {
    pub fn sanitized(min: u32, max: u32) -> Self {
        let min = min.min(99);
        let max = max.clamp(min + 1, 100);
        Self { min, max }
    }

    pub fn is_custom(self) -> bool {
        self.min > 0 || self.max < 100
    }

    pub fn clamp(self, value: u32) -> u32 {
        value.clamp(self.min, self.max)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppConfig {
    #[serde(default)]
    pub sync_enabled: bool,
    /// When true, brightness & contrast changes are only sent to displays when the user releases the slider
    #[serde(default)]
    pub apply_on_release: bool,
    /// Per-monitor software dimming override (keyed by GDI device name)
    #[serde(default)]
    pub software_dimming_monitors: HashMap<String, bool>,
    /// Last known software brightness values (0..=100)
    #[serde(default)]
    pub software_brightness: HashMap<String, u32>,
    /// Per-monitor custom brightness min/max limits (default 0..=100)
    #[serde(default)]
    pub monitor_limits: HashMap<String, BrightnessRange>,
}

impl AppConfig {
    pub fn range_for(&self, id: &str) -> BrightnessRange {
        self.monitor_limits
            .get(id)
            .copied()
            .map(|r| BrightnessRange::sanitized(r.min, r.max))
            .unwrap_or_default()
    }

    pub fn set_range_for(&mut self, id: &str, min: u32, max: u32) -> BrightnessRange {
        let r = BrightnessRange::sanitized(min, max);
        if r.is_custom() {
            self.monitor_limits.insert(id.to_string(), r);
        } else {
            self.monitor_limits.remove(id);
        }
        r
    }

    fn config_path() -> Option<PathBuf> {
        let appdata = std::env::var_os("APPDATA")?;
        Some(
            PathBuf::from(appdata)
                .join("LumaControl")
                .join("config.json"),
        )
    }

    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    /// Atomic save: write to a temp file then rename, so a crash never leaves a corrupt config.
    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let Ok(json) = serde_json::to_string_pretty(self) else {
            return;
        };
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, json).is_err() || fs::rename(&tmp, &path).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }
}

#[derive(Clone)]
struct ConfigInner {
    cfg: AppConfig,
    persist: bool,
}

#[derive(Clone)]
pub struct ConfigStore {
    inner: Arc<Mutex<ConfigInner>>,
    io_lock: Arc<Mutex<()>>,
}

impl ConfigStore {
    pub fn new(cfg: AppConfig) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ConfigInner { cfg, persist: true })),
            io_lock: Arc::new(Mutex::new(())),
        }
    }

    #[cfg(test)]
    pub fn new_ephemeral(cfg: AppConfig) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ConfigInner {
                cfg,
                persist: false,
            })),
            io_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn snapshot(&self) -> AppConfig {
        self.read(Clone::clone)
    }

    pub fn update_in_memory<R>(&self, f: impl FnOnce(&mut AppConfig) -> R) -> R {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        f(&mut guard.cfg)
    }

    pub fn flush_save(&self) {
        let to_save = {
            let guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if guard.persist {
                Some(guard.cfg.clone())
            } else {
                None
            }
        };
        if let Some(cfg) = to_save {
            let _io = match self.io_lock.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            cfg.save();
        }
    }

    pub fn update<R>(&self, f: impl FnOnce(&mut AppConfig) -> R) -> R {
        let (r, to_save) = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let r = f(&mut guard.cfg);
            let to_save = if guard.persist {
                Some(guard.cfg.clone())
            } else {
                None
            };
            (r, to_save)
        };
        if let Some(cfg) = to_save {
            let _io = match self.io_lock.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            cfg.save();
        }
        r
    }

    fn read<R>(&self, f: impl FnOnce(&AppConfig) -> R) -> R {
        match self.inner.lock() {
            Ok(g) => f(&g.cfg),
            Err(poisoned) => f(&poisoned.into_inner().cfg),
        }
    }

    pub fn range_for(&self, id: &str) -> BrightnessRange {
        self.read(|c| c.range_for(id))
    }

    pub fn sync_enabled(&self) -> bool {
        self.read(|c| c.sync_enabled)
    }

    pub fn apply_on_release(&self) -> bool {
        self.read(|c| c.apply_on_release)
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let subkey = to_wide(AUTOSTART_REG_PATH);
        let value_name = to_wide(AUTOSTART_VALUE_NAME);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let exists =
            RegQueryValueExW(hkey, PCWSTR(value_name.as_ptr()), None, None, None, None).is_ok();
        let _ = RegCloseKey(hkey);
        exists
    }
}

pub fn set_autostart_enabled(enabled: bool) -> Result<(), String> {
    // Resolve the exe path BEFORE opening the key so no early return can leak the handle
    let cmd = if enabled {
        let exe = std::env::current_exe().map_err(|e| format!("Uygulama yolu alınamadı: {e}"))?;
        Some(format!("\"{}\" --minimized", exe.display()))
    } else {
        None
    };

    unsafe {
        let subkey = to_wide(AUTOSTART_REG_PATH);
        let value_name = to_wide(AUTOSTART_VALUE_NAME);
        let mut hkey = HKEY::default();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_WRITE,
            &mut hkey,
        )
        .ok()
        .map_err(|e| format!("Kayıt defteri açılamadı: {e}"))?;

        let result = match cmd {
            Some(cmd) => {
                let wide_cmd = to_wide(&cmd);
                let bytes =
                    std::slice::from_raw_parts(wide_cmd.as_ptr() as *const u8, wide_cmd.len() * 2);
                RegSetValueExW(hkey, PCWSTR(value_name.as_ptr()), 0, REG_SZ, Some(bytes))
                    .ok()
                    .map_err(|e| format!("Başlangıç kaydı yazılamadı: {e}"))
            }
            None => {
                let _ = RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr()));
                Ok(())
            }
        };

        let _ = RegCloseKey(hkey);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_is_always_valid() {
        for (min, max) in [(0, 0), (100, 100), (99, 5), (50, 40), (0, 100), (7, 1000)] {
            let r = BrightnessRange::sanitized(min, max);
            assert!(r.min < r.max && r.max <= 100, "{min}..{max} -> {r:?}");
        }
    }

    #[test]
    fn range_clamps_and_detects_custom() {
        let r = BrightnessRange::sanitized(5, 80);
        assert!(r.is_custom());
        assert_eq!((r.clamp(0), r.clamp(50), r.clamp(100)), (5, 50, 80));
        assert!(!BrightnessRange::default().is_custom());
    }

    #[test]
    fn default_range_is_removed_from_map() {
        let mut c = AppConfig::default();
        c.set_range_for("A", 5, 80);
        assert_eq!(c.range_for("A"), BrightnessRange { min: 5, max: 80 });
        c.set_range_for("A", 0, 100);
        assert!(c.monitor_limits.is_empty());
    }

    #[test]
    fn old_config_without_new_fields_still_loads() {
        let c: AppConfig = serde_json::from_str(r#"{"sync_enabled":true}"#).unwrap();
        assert!(c.sync_enabled && !c.apply_on_release && c.monitor_limits.is_empty());
    }

    #[test]
    fn invalid_stored_limits_are_sanitized_on_read() {
        let mut c = AppConfig::default();
        c.monitor_limits
            .insert("A".into(), BrightnessRange { min: 90, max: 10 });
        let r = c.range_for("A");
        assert!(r.min < r.max && r.max <= 100);
    }

    #[test]
    fn update_in_memory_updates_immediately_without_blocking() {
        let store = ConfigStore::new_ephemeral(AppConfig::default());
        store.update_in_memory(|c| {
            c.software_brightness.insert("D1".into(), 42);
        });
        assert_eq!(store.snapshot().software_brightness.get("D1"), Some(&42));
    }

    #[test]
    fn concurrent_update_and_snapshot_do_not_deadlock() {
        let store = ConfigStore::new_ephemeral(AppConfig::default());
        let s2 = store.clone();
        let h = std::thread::spawn(move || {
            for i in 0..50 {
                s2.update(|c| c.sync_enabled = i % 2 == 0);
            }
        });
        for _ in 0..50 {
            let _ = store.snapshot();
        }
        h.join().unwrap();
    }
}
