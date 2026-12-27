use crate::renderer::RenderBackend;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};

const AUTOSTART_REG_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const AUTOSTART_VALUE_NAME: &str = "DimKit";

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

    fn for_monitor(limits: &HashMap<String, Self>, id: &str) -> Self {
        limits
            .get(id)
            .map(|range| Self::sanitized(range.min, range.max))
            .unwrap_or_default()
    }

    fn store_for_monitor(self, limits: &mut HashMap<String, Self>, id: &str) -> Self {
        if self.is_custom() {
            limits.insert(id.to_owned(), self);
        } else {
            limits.remove(id);
        }
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_backend: Option<RenderBackend>,
    #[serde(default)]
    pub sync_enabled: bool,
    /// When true, brightness & contrast changes are only sent to displays when the user releases the slider
    #[serde(default)]
    pub apply_on_release: bool,
    /// Per-monitor software dimming override (keyed by Windows monitor device path)
    #[serde(default)]
    pub software_dimming_monitors: HashMap<String, bool>,
    /// Last known software brightness values (0..=100)
    #[serde(default)]
    pub software_brightness: HashMap<String, u32>,
    /// Per-monitor experimental software brightness boost level (0 = off, 1..=100 visual lift)
    #[serde(default)]
    pub software_boost: HashMap<String, u32>,
    /// Per-monitor custom brightness min/max limits (default 0..=100)
    #[serde(default)]
    pub monitor_limits: HashMap<String, BrightnessRange>,
    /// Per-monitor custom contrast min/max limits (default 0..=100)
    #[serde(default)]
    pub contrast_limits: HashMap<String, BrightnessRange>,
}

impl AppConfig {
    pub fn range_for(&self, id: &str) -> BrightnessRange {
        BrightnessRange::for_monitor(&self.monitor_limits, id)
    }

    pub fn set_range_for(&mut self, id: &str, min: u32, max: u32) -> BrightnessRange {
        BrightnessRange::sanitized(min, max).store_for_monitor(&mut self.monitor_limits, id)
    }

    pub fn contrast_range_for(&self, id: &str) -> BrightnessRange {
        BrightnessRange::for_monitor(&self.contrast_limits, id)
    }

    pub fn set_contrast_range_for(&mut self, id: &str, min: u32, max: u32) -> BrightnessRange {
        BrightnessRange::sanitized(min, max).store_for_monitor(&mut self.contrast_limits, id)
    }

    pub fn boost_for(&self, id: &str) -> u32 {
        self.software_boost.get(id).copied().unwrap_or(0).min(100)
    }

    pub fn set_boost_for(&mut self, id: &str, level: u32) -> u32 {
        let clamped = level.min(100);
        if clamped > 0 {
            self.software_boost.insert(id.to_string(), clamped);
        } else {
            self.software_boost.remove(id);
        }
        clamped
    }

    pub(crate) fn config_path() -> Option<PathBuf> {
        let appdata = std::env::var_os("APPDATA")?;
        Some(
            PathBuf::from(appdata)
                .join("DimKit")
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

    // Replace the existing JSON only after the temporary file is written.
    fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("Ayar klasörü oluşturulamadı: {error}"))?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|error| format!("Ayarlar JSON biçimine dönüştürülemedi: {error}"))?;
        let tmp = path.with_extension("json.tmp");
        if let Err(error) = fs::write(&tmp, json).and_then(|()| fs::rename(&tmp, path)) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("Ayar dosyası kaydedilemedi: {error}"));
        }
        Ok(())
    }
}

struct ConfigInner {
    cfg: AppConfig,
    persist: bool,
    dirty: bool,
    save_error: Option<String>,
}

#[derive(Clone)]
pub struct ConfigStore {
    inner: Arc<Mutex<ConfigInner>>,
    io_lock: Arc<Mutex<()>>,
    save_path: Option<PathBuf>,
}

impl ConfigStore {
    pub fn new(cfg: AppConfig) -> Self {
        Self::with_path(cfg, AppConfig::config_path())
    }

    fn with_path(cfg: AppConfig, path: Option<PathBuf>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ConfigInner {
                cfg,
                persist: true,
                dirty: false,
                save_error: None,
            })),
            io_lock: Arc::new(Mutex::new(())),
            save_path: path,
        }
    }

    #[cfg(test)]
    pub fn new_ephemeral(cfg: AppConfig) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ConfigInner {
                cfg,
                persist: false,
                dirty: false,
                save_error: None,
            })),
            io_lock: Arc::new(Mutex::new(())),
            save_path: None,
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
        guard.dirty = guard.persist;
        f(&mut guard.cfg)
    }

    pub fn save_error(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .save_error
            .clone()
    }

    pub fn flush_save(&self) {
        // Serialize the snapshot with its write so a late writer always sees newer edits.
        let _io = self
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let to_save = {
            let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !guard.dirty {
                return;
            }
            // An edit made while this snapshot is written marks the store dirty again.
            guard.dirty = false;
            guard.cfg.clone()
        };
        let result = self
            .save_path
            .as_deref()
            .ok_or_else(|| "APPDATA ortam değişkeni bulunamadı.".to_owned())
            .and_then(|path| to_save.save(path));
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.dirty |= result.is_err();
        guard.save_error = result.err();
    }

    pub fn update<R>(&self, f: impl FnOnce(&mut AppConfig) -> R) -> R {
        let r = self.update_in_memory(f);
        self.flush_save();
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

    pub fn contrast_range_for(&self, id: &str) -> BrightnessRange {
        self.read(|c| c.contrast_range_for(id))
    }

    pub fn sync_enabled(&self) -> bool {
        self.read(|c| c.sync_enabled)
    }

    pub fn apply_on_release(&self) -> bool {
        self.read(|c| c.apply_on_release)
    }

    pub fn render_backend(&self) -> Option<RenderBackend> {
        self.read(|c| c.render_backend)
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
                let status = RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr()));
                if status == ERROR_FILE_NOT_FOUND {
                    Ok(())
                } else {
                    status
                        .ok()
                        .map_err(|e| format!("Başlangıç kaydı silinemedi: {e}"))
                }
            }
        };

        let _ = RegCloseKey(hkey);
        result
    }
}

pub fn change_autostart(
    state: &AtomicBool,
    enabled: bool,
    sync_checkmark: impl FnOnce(bool),
) -> Result<(), String> {
    finish_autostart_change(
        state,
        enabled,
        set_autostart_enabled(enabled),
        sync_checkmark,
    )
}

fn finish_autostart_change(
    state: &AtomicBool,
    enabled: bool,
    result: Result<(), String>,
    sync_checkmark: impl FnOnce(bool),
) -> Result<(), String> {
    if result.is_ok() {
        state.store(enabled, Ordering::SeqCst);
    }
    sync_checkmark(state.load(Ordering::SeqCst));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_save_preserves_file_and_retries_latest_settings() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("dimkit-config-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.json");
        let blocked_temp = path.with_extension("json.tmp");
        let original = r#"{"sync_enabled":false}"#;
        fs::write(&path, original).unwrap();
        fs::create_dir(&blocked_temp).unwrap();

        let store = ConfigStore::with_path(AppConfig::default(), Some(path.clone()));
        store.update(|config| config.sync_enabled = true);
        assert!(store.save_error().is_some());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert!(store.sync_enabled());

        store.update_in_memory(|config| config.apply_on_release = true);
        store.flush_save();
        assert!(store.save_error().is_some());

        fs::remove_dir(&blocked_temp).unwrap();
        store.flush_save();
        let saved: AppConfig = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(saved.sync_enabled);
        assert!(saved.apply_on_release);
        assert!(store.save_error().is_none());
        assert!(!blocked_temp.exists());

        fs::remove_file(&path).unwrap();
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn autostart_failure_restores_the_previous_checkmark() {
        let state = AtomicBool::new(true);
        let result =
            finish_autostart_change(&state, false, Err("access denied".into()), |checked| {
                assert!(checked);
            });
        assert_eq!(result, Err("access denied".into()));
        assert!(state.load(Ordering::SeqCst));
        finish_autostart_change(&state, false, Ok(()), |checked| assert!(!checked)).unwrap();
        assert!(!state.load(Ordering::SeqCst));
    }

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
        assert!(
            c.sync_enabled
                && !c.apply_on_release
                && c.monitor_limits.is_empty()
                && c.contrast_limits.is_empty()
                && c.software_boost.is_empty()
        );
    }

    #[test]
    fn software_boost_defaults_to_zero_clamps_and_clears_on_disable() {
        let mut c = AppConfig::default();
        assert_eq!(c.boost_for("M1"), 0);
        assert_eq!(c.set_boost_for("M1", 45), 45);
        assert_eq!(c.boost_for("M1"), 45);
        assert_eq!(c.set_boost_for("M1", 250), 100);
        assert_eq!(c.boost_for("M1"), 100);
        assert_eq!(c.set_boost_for("M1", 0), 0);
        assert!(c.software_boost.is_empty());
    }

    #[test]
    fn contrast_limits_set_reset_and_sanitize() {
        let mut c = AppConfig::default();
        assert_eq!(c.contrast_range_for("A"), BrightnessRange::default());

        let saved = c.set_contrast_range_for("A", 15, 85);
        assert_eq!(saved, BrightnessRange { min: 15, max: 85 });
        assert_eq!(
            c.contrast_range_for("A"),
            BrightnessRange { min: 15, max: 85 }
        );
        assert_eq!(c.contrast_range_for("A").clamp(5), 15);
        assert_eq!(c.contrast_range_for("A").clamp(95), 85);

        // Resetting back to default 0..=100 removes the entry from the map
        c.set_contrast_range_for("A", 0, 100);
        assert!(c.contrast_limits.is_empty());

        // Invalid stored limits are sanitized on read
        c.contrast_limits
            .insert("B".into(), BrightnessRange { min: 90, max: 10 });
        let r = c.contrast_range_for("B");
        assert!(r.min < r.max && r.max <= 100);

        // ConfigStore exposes contrast_range_for cleanly
        let store = ConfigStore::new_ephemeral(c);
        store.update(|cfg| {
            cfg.set_contrast_range_for("C", 20, 70);
        });
        assert_eq!(
            store.contrast_range_for("C"),
            BrightnessRange { min: 20, max: 70 }
        );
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
