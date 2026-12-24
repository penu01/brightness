use super::edid;
use crate::config::AppConfig;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{CreateDCW, DeleteDC, HDC};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::UI::ColorSystem::{GetDeviceGammaRamp, SetDeviceGammaRamp};

pub const MAX_BOOST_LEVEL: u32 = 100;

#[repr(C)]
#[derive(Clone, PartialEq, Eq)]
struct GammaRamp {
    red: [u16; 256],
    green: [u16; 256],
    blue: [u16; 256],
}

fn boost_gamma(boost_level: u32) -> f64 {
    let clamped = boost_level.min(MAX_BOOST_LEVEL);
    if clamped == 0 {
        1.0
    } else {
        // Monotonic midtone lift: gamma in [1/1.8 .. 1.0) lifts midtones while keeping
        // deviation within Windows SetDeviceGammaRamp's standard driver acceptance bounds.
        1.0 / (1.0 + 0.8 * (clamped as f64 / MAX_BOOST_LEVEL as f64))
    }
}

/// Builds a composed 256-entry 16-bit gamma ramp combining optional software dimming
/// (`dim_scale` in 0.15..=1.0) and optional midtone boost (`boost_level` in 0..=100).
///
/// When `dim_scale == 1.0`, the black (`0`) and white (`65535`) endpoints are strictly preserved;
/// when `boost_level == 0` and `dim_scale == 1.0`, this produces the exact linear identity ramp.
fn build_composed_ramp(dim_scale: f64, boost_level: u32) -> GammaRamp {
    let clamped_boost = boost_level.min(MAX_BOOST_LEVEL);
    let gamma = boost_gamma(clamped_boost);
    let mut ramp = GammaRamp {
        red: [0; 256],
        green: [0; 256],
        blue: [0; 256],
    };

    for i in 0..256 {
        let val = if i == 0 {
            0u16
        } else if i == 255 {
            (65535.0 * dim_scale).round().clamp(0.0, 65535.0) as u16
        } else if clamped_boost == 0 {
            let base = (i as u32) * 257; // 0..65535 linear identity
            ((base as f64) * dim_scale).round().clamp(0.0, 65535.0) as u16
        } else {
            let x = i as f64 / 255.0;
            let lifted = x.powf(gamma);
            (lifted * dim_scale * 65535.0).round().clamp(0.0, 65535.0) as u16
        };
        ramp.red[i] = val;
        ramp.green[i] = val;
        ramp.blue[i] = val;
    }
    ramp
}

fn with_target_dc<T>(
    id: &str,
    operation: impl FnOnce(HDC) -> Result<T, String>,
) -> Result<T, String> {
    let target = edid::resolve_target(id)?;
    let gdi_device_name = &target.gdi_device_name;
    let wide_name: Vec<u16> = gdi_device_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let hdc = CreateDCW(
            PCWSTR::null(),
            PCWSTR(wide_name.as_ptr()),
            PCWSTR::null(),
            None,
        );
        if hdc.is_invalid() {
            return Err(format!("GDI DC oluşturulamadı: {gdi_device_name}"));
        }
        let result = edid::resolve_target(id).and_then(|current| {
            if current.gdi_device_name != *gdi_device_name
                || current.hmonitor_raw != target.hmonitor_raw
            {
                return Err("Monitör bağlantısı değişti — Yenile'ye basın".to_string());
            }
            operation(hdc)
        });
        let _ = DeleteDC(hdc);
        result
    }
}

fn read_ramp(hdc: HDC) -> Result<GammaRamp, String> {
    let mut ramp = GammaRamp {
        red: [0; 256],
        green: [0; 256],
        blue: [0; 256],
    };
    if unsafe { GetDeviceGammaRamp(hdc, (&mut ramp as *mut GammaRamp).cast()) }.as_bool() {
        Ok(ramp)
    } else {
        Err("Mevcut gamma eğrisi okunamadı".to_string())
    }
}

fn write_ramp(hdc: HDC, ramp: &GammaRamp) -> bool {
    unsafe { SetDeviceGammaRamp(hdc, (ramp as *const GammaRamp).cast()) }.as_bool()
}

struct OwnedRamp {
    original: GammaRamp,
    applied: GammaRamp,
}

impl OwnedRamp {
    fn restore_if_current(
        &self,
        read: impl Fn() -> Result<GammaRamp, String>,
        write: impl FnOnce(&GammaRamp) -> bool,
    ) -> Result<(), String> {
        // A newer calibration takes precedence over our previous effect.
        if read()? == self.applied && (!write(&self.original) || read()? == self.applied) {
            return Err("Önceki gamma eğrisi geri yüklenemedi".to_string());
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct GammaEffects {
    state: Mutex<GammaState>,
}

#[derive(Default)]
struct GammaState {
    owned: HashMap<String, OwnedRamp>,
    stopped: bool,
}

impl GammaEffects {
    pub fn apply(&self, id: &str, dim: Option<u32>, boost: u32) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.stopped {
            return Err("Parlaklık denetimi kapatılıyor".to_string());
        }
        state.apply(id, dim, boost)
    }

    pub fn stop_and_restore(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.stopped = true;
        let targets = state.owned.keys().cloned().collect::<Vec<_>>();
        for id in targets {
            let _ = state.restore(&id);
        }
    }
}

impl GammaState {
    fn apply(&mut self, id: &str, dim: Option<u32>, boost: u32) -> Result<(), String> {
        if dim.unwrap_or(100) >= 100 && boost == 0 {
            return self.restore(id);
        }

        with_target_dc(id, |hdc| {
            let before = read_ramp(hdc)?;
            let original = match self.owned.get(id) {
                Some(owned) if owned.applied == before => owned.original.clone(),
                _ => before.clone(),
            };
            let requested = set_effect(hdc, dim, boost)?;
            // Retain a restoration record even if the post-write read fails.
            self.owned.insert(
                id.to_owned(),
                OwnedRamp {
                    original,
                    applied: requested.clone(),
                },
            );
            let after = read_ramp(hdc)?;
            let owned = self
                .owned
                .get_mut(id)
                .expect("gamma ownership was just recorded");
            owned.applied = after.clone();
            if after == owned.original {
                self.owned.remove(id);
            }
            if after == before && before != requested {
                return Err("Windows gamma değişikliğini uygulamadı".to_string());
            }
            Ok(())
        })
    }

    fn restore(&mut self, id: &str) -> Result<(), String> {
        let Some(owned) = self.owned.get(id) else {
            return Ok(());
        };
        with_target_dc(id, |hdc| {
            owned.restore_if_current(|| read_ramp(hdc), |ramp| write_ramp(hdc, ramp))
        })?;
        self.owned.remove(id);
        Ok(())
    }
}

/// Applies composed software dimming (`dim_percent`) and/or experimental midtone boost
/// (`boost_level`) via Win32 `SetDeviceGammaRamp` so the two features compose cleanly.
///
/// When software dimming is off (`dim_percent == None`), if the display driver rejects the ramp
/// this returns an `Err` immediately rather than reporting a false success state.
fn dim_scale(percent: u32) -> f64 {
    0.15 + (percent.min(100) as f64 / 100.0) * 0.85
}

fn set_effect(hdc: HDC, dim_percent: Option<u32>, boost_level: u32) -> Result<GammaRamp, String> {
    let boost = boost_level.min(MAX_BOOST_LEVEL);

    match dim_percent {
        None => {
            let ramp = build_composed_ramp(1.0, boost);
            if write_ramp(hdc, &ramp) {
                Ok(ramp)
            } else {
                Err("SetDeviceGammaRamp bu ekranda desteklenmiyor".to_string())
            }
        }
        Some(percent) => {
            let mut scale = dim_scale(percent);
            loop {
                let ramp = build_composed_ramp(scale, boost);
                if write_ramp(hdc, &ramp) {
                    return Ok(ramp);
                }
                if scale >= 1.0 {
                    return Err("SetDeviceGammaRamp bu ekranda desteklenmiyor".to_string());
                }
                scale = (scale + 0.05).min(1.0);
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
struct CliRamp {
    original: Vec<u16>,
    applied: Vec<u16>,
    pending: Option<Vec<u16>>,
}

impl GammaRamp {
    fn words(&self) -> impl Iterator<Item = u16> + '_ {
        self.red.into_iter().chain(self.green).chain(self.blue)
    }

    fn from_words(words: &[u16]) -> Result<Self, String> {
        if words.len() != 768 {
            return Err("Kayıtlı gamma eğrisi geçersiz".to_string());
        }
        Ok(Self {
            red: words[..256].try_into().unwrap(),
            green: words[256..512].try_into().unwrap(),
            blue: words[512..].try_into().unwrap(),
        })
    }

    fn matches_quantized(&self, target: &Self) -> bool {
        self.words()
            .zip(target.words())
            .all(|(a, b)| a.abs_diff(b) <= 255)
    }
}

impl CliRamp {
    fn owns(&self, current: &GammaRamp) -> bool {
        current.words().eq(self.applied.iter().copied())
            || self
                .pending
                .as_ref()
                .and_then(|words| GammaRamp::from_words(words).ok())
                .is_some_and(|pending| current.matches_quantized(&pending))
    }

    fn restore_target(&self, current: &GammaRamp) -> Result<Option<GammaRamp>, String> {
        self.owns(current)
            .then(|| GammaRamp::from_words(&self.original))
            .transpose()
    }
}

fn save_cli_ramps(path: &Path, ramps: &HashMap<String, CliRamp>) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    let write = || -> Result<(), Box<dyn std::error::Error>> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&tmp, serde_json::to_vec(ramps)?)?;
        fs::rename(&tmp, path)?;
        Ok(())
    };
    write().map_err(|error| {
        let _ = fs::remove_file(&tmp);
        format!("Gamma kaydı yazılamadı: {error}")
    })
}

fn verify_cli_ramp(requested: &GammaRamp, actual: &GammaRamp) -> Result<(), String> {
    // The tolerance applies even if the driver was already at the requested
    // quantized value and applying the same command again changed nothing.
    if actual.matches_quantized(requested) {
        Ok(())
    } else {
        Err("Windows istenen gamma değişikliğini uygulamadı".to_string())
    }
}

fn cli_journal_path(config: &Path, session: u32) -> PathBuf {
    config.with_file_name(format!("cli-gamma-session-{session}.json"))
}

fn restore_cli_ramp(
    expected_current: &GammaRamp,
    original: &GammaRamp,
    read: impl Fn() -> Result<GammaRamp, String>,
    write: impl FnOnce(&GammaRamp) -> bool,
) -> Result<(), String> {
    // Revalidate exact ownership immediately before the restore. Win32 has
    // no atomic compare-and-set for gamma ramps.
    if read()? != *expected_current {
        return Err("Gamma eğrisi başka bir işlem tarafından değiştirildi".to_string());
    }
    if expected_current != original
        && (!write(original) || !read()?.matches_quantized(original))
    {
        return Err("Önceki gamma eğrisi geri yüklenemedi".to_string());
    }
    Ok(())
}

/// One-shot CLI effects outlive the process. Keep ownership across invocations
/// so a neutral request can restore only the calibration the CLI captured.
pub fn set_software_brightness(id: &str, percent: u32, boost: u32) -> Result<(), String> {
    let config_path = AppConfig::config_path()
        .ok_or_else(|| "Gamma kaydı için APPDATA bulunamadı".to_string())?;
    // Match the scope of the Local display-writer mutex. Two sessions sharing
    // APPDATA must never replace each other's journal or temporary file.
    let mut session = 0;
    unsafe { ProcessIdToSessionId(std::process::id(), &mut session) }
        .map_err(|e| format!("Gamma kaydı için Windows oturumu bulunamadı: {e}"))?;
    let path = cli_journal_path(&config_path, session);
    let mut ramps: HashMap<String, CliRamp> = match fs::read(&path) {
        Ok(data) => {
            serde_json::from_slice(&data).map_err(|e| format!("Gamma kaydı okunamadı: {e}"))?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
        Err(error) => return Err(format!("Gamma kaydı okunamadı: {error}")),
    };
    let neutral = percent >= 100 && boost == 0;
    if neutral && !ramps.contains_key(id) {
        return Ok(());
    }
    with_target_dc(id, |hdc| {
        let before = read_ramp(hdc)?;
        let original = ramps
            .get(id)
            .map(|ramp| ramp.restore_target(&before))
            .transpose()?
            .flatten();
        if neutral {
            if let Some(original) = original {
                restore_cli_ramp(
                    &before,
                    &original,
                    || read_ramp(hdc),
                    |ramp| write_ramp(hdc, ramp),
                )?;
            }
            ramps.remove(id);
            return save_cli_ramps(&path, &ramps);
        }

        let original = original.unwrap_or_else(|| before.clone());
        let requested = build_composed_ramp(dim_scale(percent), boost);
        ramps.insert(
            id.to_string(),
            CliRamp {
                original: original.words().collect(),
                applied: before.words().collect(),
                pending: Some(requested.words().collect()),
            },
        );
        save_cli_ramps(&path, &ramps)?;
        if !before.matches_quantized(&requested) && !write_ramp(hdc, &requested) {
            if let Some(entry) = ramps.get_mut(id) {
                entry.pending = None;
            }
            save_cli_ramps(&path, &ramps)?;
            return Err("Windows istenen gamma değişikliğini uygulamadı".to_string());
        }
        let actual = read_ramp(hdc)?;
        verify_cli_ramp(&requested, &actual)?;
        if actual == original {
            ramps.remove(id);
        } else {
            ramps.insert(
                id.to_string(),
                CliRamp {
                    original: original.words().collect(),
                    applied: actual.words().collect(),
                    pending: None,
                },
            );
        }
        save_cli_ramps(&path, &ramps)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn cli_can_restore_calibration_across_invocations() {
        let original = build_composed_ramp(1.0, 20);
        let applied = build_composed_ramp(0.8, 0);
        let pending = build_composed_ramp(0.7, 0);
        let entry = CliRamp {
            original: original.words().collect(),
            applied: applied.words().collect(),
            pending: Some(pending.words().collect()),
        };
        let entry: CliRamp = serde_json::from_slice(&serde_json::to_vec(&entry).unwrap()).unwrap();
        assert!(entry.restore_target(&applied).unwrap() == Some(original.clone()));
        assert!(entry.restore_target(&pending).unwrap() == Some(original.clone()));
        let quantized =
            GammaRamp::from_words(&pending.words().map(|word| word & 0xff00).collect::<Vec<_>>())
                .unwrap();
        assert!(entry.restore_target(&quantized).unwrap() == Some(original.clone()));
        assert!(entry
            .restore_target(&build_composed_ramp(1.0, 35))
            .unwrap()
            .is_none());
    }

    #[test]
    fn cli_rejects_a_successful_win32_call_that_left_the_ramp_unchanged() {
        let before = build_composed_ramp(1.0, 0);
        let requested = build_composed_ramp(0.85, 0);
        let quantized =
            GammaRamp::from_words(&requested.words().map(|word| word & 0xff00).collect::<Vec<_>>())
                .unwrap();
        assert!(verify_cli_ramp(&requested, &before).is_err());
        assert!(verify_cli_ramp(&requested, &requested).is_ok());
        assert!(verify_cli_ramp(&requested, &quantized).is_ok());
        assert!(verify_cli_ramp(&before, &before).is_ok());
    }

    #[test]
    fn cli_restore_rechecks_that_the_effect_is_still_current() {
        let owned = build_composed_ramp(0.8, 0);
        let original = build_composed_ramp(1.0, 20);
        let external = build_composed_ramp(1.0, 30);
        let result = restore_cli_ramp(
            &owned,
            &original,
            || Ok(external.clone()),
            |_| panic!("must not overwrite an external ramp"),
        );
        assert!(result.is_err());
    }

    #[test]
    fn cli_journal_names_follow_the_session_lock_scope() {
        let config = Path::new("LumaControl/config.json");
        let first = cli_journal_path(config, 5);
        let second = cli_journal_path(config, 6);
        assert_eq!(first, cli_journal_path(config, 5));
        assert_ne!(first, second);
        assert_ne!(first.with_extension("tmp"), second.with_extension("tmp"));
    }

    #[test]
    fn restores_captured_calibration_only_while_effect_is_current() {
        let owned = OwnedRamp {
            original: build_composed_ramp(1.0, 10),
            applied: build_composed_ramp(0.75, 10),
        };
        let current = RefCell::new(owned.applied.clone());
        owned
            .restore_if_current(
                || Ok(current.borrow().clone()),
                |ramp| {
                    current.replace(ramp.clone());
                    true
                },
            )
            .unwrap();
        assert!(*current.borrow() == owned.original);

        let newer_calibration = build_composed_ramp(1.0, 20);
        owned
            .restore_if_current(
                || Ok(newer_calibration.clone()),
                |_| panic!("must preserve a newer calibration"),
            )
            .unwrap();

        assert!(owned
            .restore_if_current(|| Ok(owned.applied.clone()), |_| true)
            .is_err());
    }

    #[test]
    fn shutdown_blocks_new_gamma_effects() {
        let effects = GammaEffects::default();
        effects.stop_and_restore();
        assert_eq!(
            effects.apply("unused", Some(70), 0),
            Err("Parlaklık denetimi kapatılıyor".to_string())
        );
    }

    #[test]
    fn identity_ramp_is_full_range() {
        let r = build_composed_ramp(1.0, 0);
        assert_eq!((r.red[0], r.red[255]), (0, 65535));
        for i in 0..256 {
            let expected = (i as u16) * 257;
            assert_eq!(r.red[i], expected);
            assert_eq!(r.green[i], expected);
            assert_eq!(r.blue[i], expected);
        }
    }

    #[test]
    fn dimmed_ramp_is_monotonic_and_darker() {
        let r = build_composed_ramp(0.15, 0);
        assert!(r.green.windows(2).all(|w| w[0] <= w[1]));
        assert!(r.blue[255] < 65535 && r.blue[255] > 0);
    }

    #[test]
    fn boost_curve_preserves_endpoints_is_monotonic_and_brightens_midtones() {
        let identity = build_composed_ramp(1.0, 0);
        let mut prev_mid = identity.red[128];

        for level in [1, 25, 50, 100] {
            let r = build_composed_ramp(1.0, level);
            assert_eq!(r.red[0], 0, "black endpoint must stay 0 at boost {level}");
            assert_eq!(
                r.red[255], 65535,
                "white endpoint must stay 65535 at boost {level}"
            );
            assert!(
                r.red.windows(2).all(|w| w[0] <= w[1]),
                "ramp must be monotonic at boost {level}"
            );
            assert_eq!(r.red, r.green);
            assert_eq!(r.red, r.blue);

            for i in 1..255 {
                assert!(
                    r.red[i] >= identity.red[i],
                    "entry {i} should not darken at boost {level}"
                );
            }
            assert!(
                r.red[128] > prev_mid,
                "midtone at boost {level} should brighten beyond previous level"
            );
            prev_mid = r.red[128];
        }
    }

    #[test]
    fn boost_composes_with_software_dimming() {
        let dimmed_only = build_composed_ramp(0.5, 0);
        let composed = build_composed_ramp(0.5, 60);
        let boosted_only = build_composed_ramp(1.0, 60);

        assert_eq!(composed.red[0], 0);
        assert_eq!(composed.red[255], dimmed_only.red[255]);
        assert!(composed.red.windows(2).all(|w| w[0] <= w[1]));
        assert!(composed.red[128] > dimmed_only.red[128]);
        assert!(composed.red[128] < boosted_only.red[128]);
    }
}
