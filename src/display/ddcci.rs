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
        |pm, val| unsafe { SetMonitorContrast(pm, val) },
        "DDC/CI kontrast yazma başarısız",
    )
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
                if ok != 0 && maximum > 0 {
                    let pct = ((current as f64 / maximum as f64) * 100.0).round() as u32;
                    return Ok(DdcValue {
                        percent: pct.min(100),
                        max_value: maximum,
                    });
                }

                // 2. Fallback to High-level API
                let mut min_v: u32 = 0;
                let mut cur_v: u32 = 0;
                let mut max_v: u32 = 0;
                if hl_get(pm.hPhysicalMonitor, &mut min_v, &mut cur_v, &mut max_v) != 0
                    && max_v > min_v
                {
                    let pct = (((cur_v.saturating_sub(min_v)) as f64 / (max_v - min_v) as f64)
                        * 100.0)
                        .round() as u32;
                    return Ok(DdcValue {
                        percent: pct.min(100),
                        max_value: max_v,
                    });
                }
            }
        }

        last_err = err_msg.to_string();
    }

    Err(last_err)
}

fn write_vcp_or_hl<F>(
    hmonitor_raw: isize,
    vcp_code: u8,
    percent: u32,
    max_vcp_hint: Option<u32>,
    hl_set: F,
    err_msg: &str,
) -> Result<(), String>
where
    F: Fn(windows::Win32::Foundation::HANDLE, u32) -> i32,
{
    let hmonitor = HMONITOR(hmonitor_raw as *mut _);
    let clamped = percent.min(100);
    let max_val = max_vcp_hint.filter(|&m| m > 0).unwrap_or(100);
    let target_vcp = ((clamped as f64 / 100.0) * max_val as f64).round() as u32;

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
                if SetVCPFeature(pm.hPhysicalMonitor, vcp_code, target_vcp) != 0 {
                    return Ok(());
                }

                // 2. Fallback to High-level API (expects a value in the monitor's own min..max
                //    range, i.e. the same scale as `target_vcp`, not a 0..100 percentage)
                if hl_set(pm.hPhysicalMonitor, target_vcp) != 0 {
                    return Ok(());
                }
            }
        }

        last_err = err_msg.to_string();
    }

    Err(last_err)
}
