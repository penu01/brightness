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
    pub max_value: u32,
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
    hmonitor_raw: isize,
    percent: u32,
    max_vcp_hint: Option<u32>,
) -> Result<(), String> {
    write_vcp_or_hl(
        hmonitor_raw,
        VCP_LUMINANCE,
        percent,
        max_vcp_hint,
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
    hmonitor_raw: isize,
    percent: u32,
    max_vcp_hint: Option<u32>,
) -> Result<(), String> {
    write_vcp_or_hl(
        hmonitor_raw,
        VCP_CONTRAST,
        percent,
        max_vcp_hint,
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

fn percent_to_vcp(percent: u32, max_vcp_hint: Option<u32>) -> u32 {
    let clamped = percent.min(100);
    let max_val = max_vcp_hint.filter(|&m| m > 0).unwrap_or(100);
    ((clamped as f64 / 100.0) * max_val as f64).round() as u32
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

        for pm in &guard.monitors {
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
                            max_value: maximum,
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
                            max_value: max_v,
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
    hmonitor_raw: isize,
    vcp_code: u8,
    percent: u32,
    max_vcp_hint: Option<u32>,
    hl_get: FG,
    hl_set: FS,
    err_msg: &str,
) -> Result<(), String>
where
    FG: Fn(windows::Win32::Foundation::HANDLE, *mut u32, *mut u32, *mut u32) -> i32,
    FS: Fn(windows::Win32::Foundation::HANDLE, u32) -> i32,
{
    let hmonitor = HMONITOR(hmonitor_raw as *mut _);
    let target_vcp = percent_to_vcp(percent, max_vcp_hint);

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

        let mut any_ok = false;
        for pm in &guard.monitors {
            unsafe {
                // 1. Low-level VCP feature (scaling unchanged: 0..=max_vcp)
                if SetVCPFeature(pm.hPhysicalMonitor, vcp_code, target_vcp) != 0 {
                    any_ok = true;
                    continue;
                }

                // 2. Fallback to High-level API: query the monitor's own min..=max range
                //    so non-zero minimums are preserved instead of sending out-of-range values
                let mut min_v: u32 = 0;
                let mut cur_v: u32 = 0;
                let mut max_v: u32 = 0;
                let hl_target = if hl_get(pm.hPhysicalMonitor, &mut min_v, &mut cur_v, &mut max_v)
                    != 0
                    && max_v > min_v
                {
                    percent_to_range(percent, min_v, max_v)
                } else {
                    target_vcp
                };

                if hl_set(pm.hPhysicalMonitor, hl_target) != 0 {
                    any_ok = true;
                }
            }
        }

        if any_ok {
            return Ok(());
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

        assert_eq!(percent_to_vcp(0, Some(255)), 0);
        assert_eq!(percent_to_vcp(50, Some(255)), 128);
        assert_eq!(percent_to_vcp(100, Some(255)), 255);
        assert_eq!(percent_to_vcp(150, Some(255)), 255);
        assert_eq!(percent_to_vcp(50, None), 50);
        assert_eq!(percent_to_vcp(50, Some(0)), 50);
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
