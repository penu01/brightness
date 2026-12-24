use std::collections::HashMap;
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED,
    DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME,
    DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::{BOOL, ERROR_INSUFFICIENT_BUFFER, LPARAM, RECT, WIN32_ERROR};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};

#[derive(Debug, Clone)]
pub struct EnumeratedDisplay {
    pub hmonitor_raw: isize,
    pub gdi_device_name: String,
    pub target_id: Option<String>,
    pub friendly_name: String,
    pub is_internal: bool,
    pub is_primary: bool,
    pub connection_type: String,
}

#[derive(Debug, Clone)]
struct TargetMetadata {
    target_id: Option<String>,
    friendly_name: String,
    is_internal: bool,
    connection_type: String,
}

fn utf16_slice_to_string(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..end]).trim().to_string()
}

fn is_internal_tech(tech: DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY) -> bool {
    matches!(
        tech,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
    )
}

fn tech_label(tech: DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY) -> &'static str {
    if is_internal_tech(tech) {
        return "Dahili";
    }
    match tech.0 {
        5 => "HDMI",
        10 => "DisplayPort",
        4 => "DVI",
        0 => "VGA",
        _ => "Harici",
    }
}

/// Queries Windows Display Configuration (CCD) to map GDI device names (e.g. `\\.\DISPLAY1`)
/// to real EDID friendly names (e.g. `VG249QM5A`) and output technology.
fn query_target_metadata_by_gdi_name() -> HashMap<String, TargetMetadata> {
    let mut map = HashMap::new();

    unsafe {
        let mut paths = Vec::new();
        for _ in 0..3 {
            let mut num_paths = 0;
            let mut num_modes = 0;
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut num_paths, &mut num_modes)
                != WIN32_ERROR(0)
            {
                return map;
            }
            let mut candidate = vec![DISPLAYCONFIG_PATH_INFO::default(); num_paths as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); num_modes as usize];
            match QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut num_paths,
                candidate.as_mut_ptr(),
                &mut num_modes,
                modes.as_mut_ptr(),
                None,
            ) {
                WIN32_ERROR(0) => {
                    candidate.truncate(num_paths as usize);
                    paths = candidate;
                    break;
                }
                ERROR_INSUFFICIENT_BUFFER => continue,
                _ => return map,
            }
        }

        for path in &paths {
            let mut source_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                viewGdiDeviceName: [0; 32],
            };

            if DisplayConfigGetDeviceInfo(&mut source_name.header) != 0 {
                continue;
            }
            let gdi_name = utf16_slice_to_string(&source_name.viewGdiDeviceName);
            if gdi_name.is_empty() {
                continue;
            }

            let mut target_name = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..Default::default()
            };

            let has_target = DisplayConfigGetDeviceInfo(&mut target_name.header) == 0;
            let friendly = if has_target {
                utf16_slice_to_string(&target_name.monitorFriendlyDeviceName)
            } else {
                String::new()
            };
            let tech = path.targetInfo.outputTechnology;
            let internal = is_internal_tech(tech);
            let conn = tech_label(tech).to_string();

            let display_name = if friendly.is_empty() {
                if internal {
                    "Dahili Ekran".to_string()
                } else {
                    format!("Harici Monitör ({})", gdi_name)
                }
            } else {
                friendly
            };

            let target_path = if has_target {
                utf16_slice_to_string(&target_name.monitorDevicePath)
            } else {
                String::new()
            };
            map.entry(gdi_name)
                .and_modify(|metadata: &mut TargetMetadata| metadata.target_id = None)
                .or_insert(TargetMetadata {
                    target_id: (!target_path.is_empty()).then(|| target_path.to_lowercase()),
                    friendly_name: display_name,
                    is_internal: internal,
                    connection_type: conn,
                });
        }
    }

    map
}

struct EnumContext {
    handles: Vec<HMONITOR>,
}

unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut EnumContext);
    ctx.handles.push(hmonitor);
    BOOL(1)
}

pub fn enumerate_displays() -> Vec<EnumeratedDisplay> {
    let metadata_map = query_target_metadata_by_gdi_name();
    let mut ctx = EnumContext {
        handles: Vec::new(),
    };

    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(enum_monitor_proc),
            LPARAM(&mut ctx as *mut EnumContext as isize),
        );
    }

    let mut displays = Vec::new();
    for hmonitor in ctx.handles {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;

        let ok = unsafe { GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _ as *mut _) };
        if !ok.as_bool() {
            continue;
        }

        let gdi_name = utf16_slice_to_string(&info.szDevice);
        let is_primary = (info.monitorInfo.dwFlags & 1) != 0; // MONITORINFOF_PRIMARY = 1

        let (friendly_name, is_internal, connection_type) =
            if let Some(meta) = metadata_map.get(&gdi_name) {
                (
                    meta.friendly_name.clone(),
                    meta.is_internal,
                    meta.connection_type.clone(),
                )
            } else {
                (gdi_name.clone(), false, "Bilinmiyor".to_string())
            };

        displays.push(EnumeratedDisplay {
            hmonitor_raw: hmonitor.0 as isize,
            target_id: metadata_map
                .get(&gdi_name)
                .and_then(|meta| meta.target_id.clone()),
            gdi_device_name: gdi_name,
            friendly_name,
            is_internal,
            is_primary,
            connection_type,
        });
    }

    // Sort: internal display first, then external displays by name; the device name breaks ties
    // so identical monitor models keep a stable order between refreshes
    displays.sort_by(|a, b| {
        b.is_internal
            .cmp(&a.is_internal)
            .then_with(|| a.friendly_name.cmp(&b.friendly_name))
            .then_with(|| a.gdi_device_name.cmp(&b.gdi_device_name))
    });

    displays
}

pub fn resolve_target(id: &str) -> Result<EnumeratedDisplay, String> {
    find_target(enumerate_displays(), id)
}

fn find_target(displays: Vec<EnumeratedDisplay>, id: &str) -> Result<EnumeratedDisplay, String> {
    let mut matches = displays
        .into_iter()
        .filter(|display| display.target_id.as_deref() == Some(id));
    match (matches.next(), matches.next()) {
        (Some(display), None) => Ok(display),
        _ => Err("Monitör kimliği doğrulanamadı — Yenile'ye basın".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_lookup_follows_the_device_path_after_display_names_swap() {
        let display = |name: &str, target: &str, handle| EnumeratedDisplay {
            hmonitor_raw: handle,
            gdi_device_name: name.into(),
            target_id: Some(target.into()),
            friendly_name: "Identical model".into(),
            is_internal: false,
            is_primary: false,
            connection_type: "HDMI".into(),
        };
        let replacement = display("DISPLAY1", "other-path", 1);
        let moved = display("DISPLAY2", "original-path", 2);
        assert!(find_target(vec![replacement.clone()], "original-path").is_err());
        assert_eq!(
            find_target(vec![replacement, moved.clone()], "original-path")
                .unwrap()
                .hmonitor_raw,
            2,
        );
        assert!(find_target(vec![moved.clone(), moved], "original-path").is_err());
    }

    #[test]
    fn utf16_stops_at_nul_and_trims() {
        let mut buf = [0u16; 8];
        for (i, c) in " ab ".encode_utf16().enumerate() {
            buf[i] = c;
        }
        assert_eq!(utf16_slice_to_string(&buf), "ab");
        assert_eq!(utf16_slice_to_string(&[]), "");
    }
}
