use super::edid::{self, EnumeratedDisplay};
use std::thread;
use std::time::Duration;
use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitors, GetMonitorBrightness, GetMonitorContrast,
    GetNumberOfPhysicalMonitorsFromHMONITOR, GetPhysicalMonitorsFromHMONITOR,
    GetVCPFeatureAndVCPFeatureReply, SetMonitorBrightness, SetMonitorContrast, SetVCPFeature,
    PHYSICAL_MONITOR,
};
use windows::Win32::Graphics::Gdi::HMONITOR;

/// VCP Code 0x10 = Luminance (Hardware Brightness)
const VCP_LUMINANCE: u8 = 0x10;
/// VCP Code 0x12 = Contrast
const VCP_CONTRAST: u8 = 0x12;

const DDC_MAX_RETRIES: u32 = 3;
const DDC_RETRY_DELAY: Duration = Duration::from_millis(45);

#[derive(Debug, Clone, Copy)]
pub struct DdcValue {
    pub percent: u32,
    pub range: DdcRange,
}

#[derive(Debug, Clone, Copy)]
pub enum DdcRange {
    Vcp { max: u32 },
    HighLevel { min: u32, max: u32 },
}

struct PhysicalMonitorsGuard {
    monitors: Vec<PHYSICAL_MONITOR>,
}

impl PhysicalMonitorsGuard {
    fn acquire(hmonitor: HMONITOR) -> Result<Self, String> {
        unsafe {
            let mut count: u32 = 0;
            GetNumberOfPhysicalMonitorsFromHMONITOR(hmonitor, &mut count)
                .map_err(|e| format!("Fiziksel monitör sayısı alınamadı: {e}"))?;

            if count == 0 {
                return Err("HMONITOR altında fiziksel monitör bulunamadı".to_string());
            }

            let mut monitors = vec![PHYSICAL_MONITOR::default(); count as usize];
            GetPhysicalMonitorsFromHMONITOR(hmonitor, &mut monitors)
                .map_err(|e| format!("Fiziksel monitör handle alınamadı: {e}"))?;

            Ok(Self { monitors })
        }
    }
}

impl Drop for PhysicalMonitorsGuard {
    fn drop(&mut self) {
        if !self.monitors.is_empty() {
            unsafe {
                let _ = DestroyPhysicalMonitors(&self.monitors);
            }
        }
    }
}

/// Reads monitor hardware brightness via DDC/CI (VCP 0x10) with retries and high-level fallback.
pub fn read_brightness(hmonitor_raw: isize) -> Result<DdcValue, String> {
    read_vcp_or_hl(
        hmonitor_raw,
        VCP_LUMINANCE,
        |pm, min_b, cur_b, max_b| unsafe { GetMonitorBrightness(pm, min_b, cur_b, max_b) },
        "DDC/CI yanıt vermedi (Monitör OSD'den DDC/CI açık ve ELMB kapalı mı?)",
    )
}

/// Sets monitor hardware brightness via DDC/CI (VCP 0x10) with retries and high-level fallback.
pub fn write_brightness(
    target: &EnumeratedDisplay,
    percent: u32,
    range: DdcRange,
) -> Result<(), String> {
    write_vcp_or_hl(
        target,
        VCP_LUMINANCE,
        percent,
        range,
        |pm, min_b, cur_b, max_b| unsafe { GetMonitorBrightness(pm, min_b, cur_b, max_b) },
        |pm, val| unsafe { SetMonitorBrightness(pm, val) },
        "DDC/CI parlaklık yazma başarısız",
    )
}

/// Reads monitor hardware contrast via DDC/CI (VCP 0x12) with retries and high-level fallback.
pub fn read_contrast(hmonitor_raw: isize) -> Result<DdcValue, String> {
    read_vcp_or_hl(
        hmonitor_raw,
        VCP_CONTRAST,
        |pm, min_c, cur_c, max_c| unsafe { GetMonitorContrast(pm, min_c, cur_c, max_c) },
        "DDC/CI kontrast okunamadı",
    )
}

/// Sets monitor hardware contrast via DDC/CI (VCP 0x12) with retries and high-level fallback.
pub fn write_contrast(
    target: &EnumeratedDisplay,
    percent: u32,
    range: DdcRange,
) -> Result<(), String> {
    write_vcp_or_hl(
        target,
        VCP_CONTRAST,
        percent,
        range,
        |pm, min_c, cur_c, max_c| unsafe { GetMonitorContrast(pm, min_c, cur_c, max_c) },
        |pm, val| unsafe { SetMonitorContrast(pm, val) },
        "DDC/CI kontrast yazma başarısız",
    )
}

fn vcp_to_percent(current: u32, maximum: u32) -> Option<u32> {
    if maximum == 0 {
        return None;
    }
    let pct = ((current as f64 / maximum as f64) * 100.0).round() as u32;
    Some(pct.min(100))
}

fn range_to_percent(current: u32, min_v: u32, max_v: u32) -> Option<u32> {
    if max_v <= min_v {
        return None;
    }
    let pct =
        (((current.saturating_sub(min_v)) as f64 / (max_v - min_v) as f64) * 100.0).round() as u32;
    Some(pct.min(100))
}

fn percent_to_range(percent: u32, min_v: u32, max_v: u32) -> u32 {
    if max_v <= min_v {
        return min_v;
    }
    let clamped = percent.min(100);
    let span = max_v - min_v;
    min_v + ((clamped as f64 / 100.0) * span as f64).round() as u32
}

fn write_for_range(
    range: DdcRange,
    percent: u32,
    set_vcp: impl FnOnce(u32) -> bool,
    read_high_level_range: impl FnOnce() -> Option<(u32, u32)>,
    set_high_level: impl FnOnce(u32) -> bool,
) -> bool {
    let (min, max) = match range {
        DdcRange::HighLevel { min, max } => (min, max),
        DdcRange::Vcp { max } => {
            if set_vcp(percent_to_range(percent, 0, max)) {
                return true;
            }
            // The high-level fallback can have different bounds.
            let Some(bounds) = read_high_level_range() else {
                return false;
            };
            bounds
        }
    };
    min < max && set_high_level(percent_to_range(percent, min, max))
}

fn read_vcp_or_hl<F>(
    hmonitor_raw: isize,
    vcp_code: u8,
    hl_get: F,
    err_msg: &str,
) -> Result<DdcValue, String>
where
    F: Fn(windows::Win32::Foundation::HANDLE, *mut u32, *mut u32, *mut u32) -> i32,
{
    let hmonitor = HMONITOR(hmonitor_raw as *mut _);
    let mut last_err = String::new();

    for attempt in 0..DDC_MAX_RETRIES {
        if attempt > 0 {
            thread::sleep(DDC_RETRY_DELAY);
        }

        let guard = match PhysicalMonitorsGuard::acquire(hmonitor) {
            Ok(g) => g,
            Err(e) => {
                last_err = e;
                continue;
            }
        };

        let [pm] = guard.monitors.as_slice() else {
            return Err(
                "Birden fazla fiziksel monitör aynı ekran kaynağını kullanıyor".to_string(),
            );
        };
        {
            unsafe {
                // 1. Low-level VCP feature
                let mut current: u32 = 0;
                let mut maximum: u32 = 0;
                let ok = GetVCPFeatureAndVCPFeatureReply(
                    pm.hPhysicalMonitor,
                    vcp_code,
                    None,
                    &mut current,
                    Some(&mut maximum),
                );
                if ok != 0 {
                    if let Some(percent) = vcp_to_percent(current, maximum) {
                        return Ok(DdcValue {
                            percent,
                            range: DdcRange::Vcp { max: maximum },
                        });
                    }
                }

                // 2. Fallback to High-level API
                let mut min_v: u32 = 0;
                let mut cur_v: u32 = 0;
                let mut max_v: u32 = 0;
                if hl_get(pm.hPhysicalMonitor, &mut min_v, &mut cur_v, &mut max_v) != 0 {
                    if let Some(percent) = range_to_percent(cur_v, min_v, max_v) {
                        return Ok(DdcValue {
                            percent,
                            range: DdcRange::HighLevel {
                                min: min_v,
                                max: max_v,
                            },
                        });
                    }
                }
            }
        }

        last_err = err_msg.to_string();
    }

    Err(last_err)
}

fn write_vcp_or_hl<FG, FS>(
    target: &EnumeratedDisplay,
    vcp_code: u8,
    percent: u32,
    range: DdcRange,
    hl_get: FG,
    hl_set: FS,
    err_msg: &str,
) -> Result<(), String>
where
    FG: Fn(windows::Win32::Foundation::HANDLE, *mut u32, *mut u32, *mut u32) -> i32,
    FS: Fn(windows::Win32::Foundation::HANDLE, u32) -> i32,
{
    let hmonitor = HMONITOR(target.hmonitor_raw as *mut _);
    let id = target
        .target_id
        .as_deref()
        .ok_or_else(|| "Monitör kimliği doğrulanamadı".to_string())?;

    let mut last_err = String::new();

    for attempt in 0..DDC_MAX_RETRIES {
        if attempt > 0 {
            thread::sleep(DDC_RETRY_DELAY);
        }

        let guard = match PhysicalMonitorsGuard::acquire(hmonitor) {
            Ok(g) => g,
            Err(e) => {
                last_err = e;
                continue;
            }
        };

        let current = edid::resolve_target(id)?;
        if current.hmonitor_raw != target.hmonitor_raw
            || current.gdi_device_name != target.gdi_device_name
        {
            return Err("Monitör bağlantısı değişti — Yenile'ye basın".to_string());
        }
        let [pm] = guard.monitors.as_slice() else {
            return Err(
                "Birden fazla fiziksel monitör aynı ekran kaynağını kullanıyor".to_string(),
            );
        };
        unsafe {
            if write_for_range(
                range,
                percent,
                |value| SetVCPFeature(pm.hPhysicalMonitor, vcp_code, value) != 0,
                || {
                    let (mut min, mut current, mut max) = (0, 0, 0);
                    (hl_get(pm.hPhysicalMonitor, &mut min, &mut current, &mut max) != 0)
                        .then_some((min, max))
                },
                |value| hl_set(pm.hPhysicalMonitor, value) != 0,
            ) {
                return Ok(());
            }
        }

        last_err = err_msg.to_string();
    }

    Err(last_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vcp_scaling_preserves_zero_based_behavior() {
        assert_eq!(vcp_to_percent(0, 100), Some(0));
        assert_eq!(vcp_to_percent(50, 100), Some(50));
        assert_eq!(vcp_to_percent(128, 255), Some(50));
        assert_eq!(vcp_to_percent(300, 100), Some(100));
        assert_eq!(vcp_to_percent(50, 0), None);

        assert_eq!(percent_to_range(0, 0, 255), 0);
        assert_eq!(percent_to_range(50, 0, 255), 128);
        assert_eq!(percent_to_range(100, 0, 255), 255);
        assert_eq!(percent_to_range(150, 0, 255), 255);
    }

    #[test]
    fn high_level_read_range_is_never_passed_to_vcp() {
        assert!(write_for_range(
            DdcRange::HighLevel { min: 20, max: 60 },
            25,
            |_| panic!("high-level ranges must bypass VCP"),
            || panic!("high-level range already known"),
            |value| value == 30,
        ));
        assert!(!write_for_range(
            DdcRange::Vcp { max: 255 },
            50,
            |value| {
                assert_eq!(value, 128);
                false
            },
            || None,
            |_| panic!("a failed high-level range query must prevent a write"),
        ));
    }

    #[test]
    fn high_level_range_scaling_preserves_nonzero_minimum() {
        assert_eq!(percent_to_range(0, 20, 100), 20);
        assert_eq!(percent_to_range(50, 20, 100), 60);
        assert_eq!(percent_to_range(100, 20, 100), 100);
        assert_eq!(percent_to_range(150, 20, 100), 100);

        assert_eq!(range_to_percent(20, 20, 100), Some(0));
        assert_eq!(range_to_percent(60, 20, 100), Some(50));
        assert_eq!(range_to_percent(100, 20, 100), Some(100));
        // Current below min_v saturates cleanly to 0%
        assert_eq!(range_to_percent(10, 20, 100), Some(0));
        // Invalid ranges
        assert_eq!(range_to_percent(50, 100, 100), None);
        assert_eq!(range_to_percent(50, 100, 20), None);
        assert_eq!(percent_to_range(50, 100, 100), 100);
        assert_eq!(percent_to_range(50, 100, 20), 100);
    }

    #[test]
    fn high_level_range_round_trips_custom_bounds() {
        for pct in [0, 25, 50, 75, 100] {
            let raw = percent_to_range(pct, 10, 210);
            assert_eq!(range_to_percent(raw, 10, 210), Some(pct));
        }
    }
}
