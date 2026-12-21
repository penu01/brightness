use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{CreateDCW, DeleteDC};
use windows::Win32::UI::ColorSystem::SetDeviceGammaRamp;

#[repr(C)]
struct GammaRamp {
    red: [u16; 256],
    green: [u16; 256],
    blue: [u16; 256],
}

fn build_ramp(scale: f64) -> GammaRamp {
    let mut ramp = GammaRamp {
        red: [0; 256],
        green: [0; 256],
        blue: [0; 256],
    };
    for i in 0..256 {
        let base = (i as u32) * 257; // 0..65535 linear identity
        let val = ((base as f64) * scale).round().min(65535.0) as u16;
        ramp.red[i] = val;
        ramp.green[i] = val;
        ramp.blue[i] = val;
    }
    ramp
}

fn apply_ramp(gdi_device_name: &str, ramp: &GammaRamp) -> Result<bool, String> {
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
        let ok = SetDeviceGammaRamp(hdc, ramp as *const GammaRamp as *const _);
        let _ = DeleteDC(hdc);
        Ok(ok.as_bool())
    }
}

/// Applies software dimming via Win32 SetDeviceGammaRamp for a GDI display (e.g. `\\.\DISPLAY2`).
/// Fallback when DDC/CI is disabled or locked (e.g. ASUS ELMB).
///
/// Slider 0..100 maps to a 0.15..1.00 luminance multiplier (never fully black). Windows rejects
/// ramps that deviate too far from identity unless a registry tweak is set, so if the requested
/// level is refused we step towards identity until the driver accepts the darkest allowed ramp.
pub fn set_software_brightness(gdi_device_name: &str, percent: u32) -> Result<(), String> {
    let clamped = percent.min(100);
    let target = 0.15 + (clamped as f64 / 100.0) * 0.85;

    let mut scale = target;
    loop {
        if apply_ramp(gdi_device_name, &build_ramp(scale))? {
            return Ok(());
        }
        if scale >= 1.0 {
            return Err("SetDeviceGammaRamp bu ekranda desteklenmiyor".to_string());
        }
        scale = (scale + 0.05).min(1.0);
    }
}

pub fn reset_gamma(gdi_device_name: &str) -> Result<(), String> {
    set_software_brightness(gdi_device_name, 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_ramp_is_full_range() {
        let r = build_ramp(1.0);
        assert_eq!((r.red[0], r.red[255]), (0, 65535));
    }

    #[test]
    fn dimmed_ramp_is_monotonic_and_darker() {
        let r = build_ramp(0.15);
        assert!(r.green.windows(2).all(|w| w[0] <= w[1]));
        assert!(r.blue[255] < 65535 && r.blue[255] > 0);
    }
}
