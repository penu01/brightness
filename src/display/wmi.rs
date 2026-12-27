use super::edid::{self, EnumeratedDisplay};
use crate::config::BrightnessRange;
use std::time::{Duration, Instant};
use windows::core::{w, BSTR, HRESULT, PCWSTR, VARIANT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket, CoUninitialize,
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Ole::{
    SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetElemsize, SafeArrayGetLBound,
    SafeArrayGetUBound,
};
use windows::Win32::System::Variant::{VT_ARRAY, VT_I4, VT_UI1, VT_UI4};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_S_TIMEDOUT,
};

const RPC_C_AUTHN_WINNT: u32 = 10;
const RPC_C_AUTHZ_NONE: u32 = 0;
pub const WMI_QUERY_TIMEOUT_MS: i32 = 2_500;
const WMI_QUERY_TIMEOUT: Duration = Duration::from_millis(WMI_QUERY_TIMEOUT_MS as u64);
const READBACK_TIMEOUT: Duration = Duration::from_millis(900);
const READBACK_INTERVAL: Duration = Duration::from_millis(60);
const ZERO_STEP_SETTLE_TIME: Duration = Duration::from_millis(400);
const ZERO_STABLE_TIME: Duration = Duration::from_millis(220);

fn check_wmi_next(hr: HRESULT, returned: u32, not_found_msg: &str) -> Result<(), String> {
    // Check WBEM_S_TIMEDOUT (0x00040004) first because its severity bit is S_OK (hr.is_ok() == true)
    if hr == HRESULT(WBEM_S_TIMEDOUT.0) {
        return Err("WMI sorgusu zaman aşımına uğradı".to_string());
    }
    hr.ok().map_err(|e| format!("WMI sonuç okunamadı: {e}"))?;
    if returned == 0 {
        return Err(not_found_msg.to_string());
    }
    Ok(())
}

fn matches_monitor_path(path: &str, instance: &str) -> bool {
    // CCD exposes a device interface path. WMI uses its PnP instance ID with
    // an optional numeric instance suffix.
    let Some(path) = path.strip_prefix(r"\\?\") else {
        return false;
    };
    let parts: Vec<_> = path.split('#').collect();
    let [bus, model, device, _interface] = parts.as_slice() else {
        return false;
    };
    let pnp_id = format!("{bus}\\{model}\\{device}");
    let instance = instance.to_ascii_lowercase();
    let pnp_id = pnp_id.to_ascii_lowercase();
    instance == pnp_id
        || instance
            .strip_prefix(&pnp_id)
            .and_then(|suffix| suffix.strip_prefix('_'))
            .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
}

fn method_status(value: &VARIANT) -> Option<u32> {
    // CIM_UINT32 is commonly marshalled as VT_I4 by the WMI COM API.
    unsafe {
        let raw = &value.as_raw().Anonymous.Anonymous;
        match raw.vt {
            vt if vt == VT_UI4.0 => Some(raw.Anonymous.ulVal),
            vt if vt == VT_I4.0 => Some(raw.Anonymous.lVal as u32),
            _ => None,
        }
    }
}

fn brightness_percent(value: &VARIANT) -> Result<u32, String> {
    let value = unsafe {
        let raw = &value.as_raw().Anonymous.Anonymous;
        match raw.vt {
            vt if vt == VT_UI1.0 => Some(u32::from(raw.Anonymous.bVal)),
            vt if vt == VT_UI4.0 => Some(raw.Anonymous.ulVal),
            vt if vt == VT_I4.0 => u32::try_from(raw.Anonymous.lVal).ok(),
            _ => None,
        }
    };
    value
        .filter(|&percent| percent <= 100)
        .ok_or_else(|| "CurrentBrightness geçersiz".to_string())
}

fn supported_levels(object: &IWbemClassObject) -> Option<Vec<u8>> {
    let mut value = VARIANT::default();
    unsafe {
        object.Get(w!("Level"), 0, &mut value, None, None).ok()?;
        let raw = &value.as_raw().Anonymous.Anonymous;
        if raw.vt != (VT_ARRAY.0 | VT_UI1.0) {
            return None;
        }
        let array = raw
            .Anonymous
            .parray
            .cast::<windows::Win32::System::Com::SAFEARRAY>();
        if array.is_null() || SafeArrayGetDim(array) != 1 || SafeArrayGetElemsize(array) != 1 {
            return None;
        }
        let first = SafeArrayGetLBound(array, 1).ok()?;
        let last = SafeArrayGetUBound(array, 1).ok()?;
        if !(1..=101).contains(&(i64::from(last) - i64::from(first) + 1)) {
            return None;
        }
        (first..=last)
            .map(|index| {
                let mut level = 0u8;
                SafeArrayGetElement(array, &index, (&mut level as *mut u8).cast()).ok()?;
                (level <= 100).then_some(level)
            })
            .collect()
    }
}

fn nearest_level(requested: u32, supported: &[u8], range: BrightnessRange) -> Option<u8> {
    let requested = range.clamp(requested) as u8;
    if supported.is_empty() {
        return Some(requested);
    }
    supported
        .iter()
        .copied()
        .filter(|&level| (range.min..=range.max).contains(&u32::from(level)))
        .min_by_key(|&level| (level.abs_diff(requested), level))
}

fn verify_binding(id: &str, expected: &EnumeratedDisplay) -> Result<(), String> {
    let current = edid::resolve_target(id)?;
    if current.is_internal
        && current.hmonitor_raw == expected.hmonitor_raw
        && current.gdi_device_name == expected.gdi_device_name
    {
        Ok(())
    } else {
        Err("WMI monitör bağlantısı değişti — Yenile'ye basın".to_string())
    }
}

fn zero_transition_step(
    current: Option<u32>,
    target: u8,
    supported: &[u8],
    range: BrightnessRange,
) -> Option<u8> {
    let crosses_zero = (current == Some(0) && target > 1)
        || (target == 0 && current.is_some_and(|level| level > 1));
    (crosses_zero
        && (range.min..=range.max).contains(&1)
        && supported.contains(&0)
        && supported.contains(&1))
    .then_some(1)
}

pub enum BrightnessWrite {
    ReadBack {
        target: EnumeratedDisplay,
        instance: String,
        expected: u32,
        stable_for: Duration,
    },
    Failed(BrightnessWriteError),
}

#[derive(Debug)]
pub struct BrightnessWriteError {
    pub message: String,
    pub observed: Option<u32>,
}

impl From<String> for BrightnessWriteError {
    fn from(message: String) -> Self {
        Self {
            message,
            observed: None,
        }
    }
}

pub struct WmiBrightnessClient {
    services: Option<IWbemServices>,
    com_initialized: bool,
}

impl Drop for WmiBrightnessClient {
    fn drop(&mut self) {
        // Release COM interface BEFORE CoUninitialize
        self.services = None;
        if self.com_initialized {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

impl WmiBrightnessClient {
    pub fn connect() -> Result<Self, String> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            // S_OK / S_FALSE must be balanced with CoUninitialize; RPC_E_CHANGED_MODE must not.
            let com_initialized = hr.is_ok();
            if hr.is_err() && hr.0 != 0x80010106u32 as i32 {
                return Err(format!("COM başlatılamadı: {hr:?}"));
            }

            // From here on, any early `?` return drops `client`, which balances CoInitializeEx.
            let mut client = Self {
                services: None,
                com_initialized,
            };

            // Process-wide security; RPC_E_TOO_LATE (already set) and other failures are
            // non-fatal here because CoSetProxyBlanket below sets security on our proxy anyway.
            let _ = CoInitializeSecurity(
                None,
                -1,
                None,
                None,
                RPC_C_AUTHN_LEVEL_DEFAULT,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
                None,
            );

            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WMI Locator oluşturulamadı: {e}"))?;

            let namespace = BSTR::from("ROOT\\WMI");
            let services = locator
                .ConnectServer(
                    &namespace,
                    &BSTR::new(),
                    &BSTR::new(),
                    &BSTR::new(),
                    0,
                    &BSTR::new(),
                    None,
                )
                .map_err(|e| format!("ROOT\\WMI bağlantısı başarısız: {e}"))?;

            CoSetProxyBlanket(
                &services,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )
            .map_err(|e| format!("WMI proxy güvenliği ayarlanamadı: {e}"))?;

            client.services = Some(services);
            Ok(client)
        }
    }

    fn active_instance(
        &self,
        query: &str,
        matches: impl Fn(&str) -> bool,
        deadline: Instant,
    ) -> Result<(IWbemClassObject, String), String> {
        unsafe {
            let services = self
                .services
                .as_ref()
                .ok_or_else(|| "WMI bağlantısı kapalı".to_string())?;
            let wql = BSTR::from("WQL");
            let query = BSTR::from(query);
            let enumerator = services
                .ExecQuery(
                    &wql,
                    &query,
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None,
                )
                .map_err(|e| format!("WMI parlaklık sorgusu başarısız: {e}"))?;

            let mut matched = None;
            loop {
                let mut objs = [None];
                let mut returned = 0;
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err("WMI sorgusu zaman aşımına uğradı".to_string());
                }
                let timeout = remaining.as_millis().clamp(1, WMI_QUERY_TIMEOUT_MS as u128) as i32;
                let hr = enumerator.Next(timeout, &mut objs, &mut returned);
                if hr == windows::Win32::Foundation::S_FALSE && returned == 0 {
                    break;
                }
                check_wmi_next(hr, returned, "WMI örneği bulunamadı")?;
                let obj = objs[0]
                    .take()
                    .ok_or_else(|| "WMI nesnesi boş".to_string())?;
                let mut value = VARIANT::default();
                obj.Get(w!("InstanceName"), 0, &mut value, None, None)
                    .map_err(|e| format!("InstanceName okunamadı: {e}"))?;
                let name = BSTR::try_from(&value)
                    .map_err(|e| format!("InstanceName okunamadı: {e}"))?
                    .to_string();
                if matches(&name) && matched.replace((obj, name)).is_some() {
                    return Err("Birden fazla aktif WMI monitör örneği eşleşti".to_string());
                }
            }
            matched.ok_or_else(|| "Aktif monitör için WMI parlaklık desteği bulunamadı".to_string())
        }
    }

    fn read_brightness(object: &IWbemClassObject) -> Result<u32, String> {
        unsafe {
            let mut val = VARIANT::default();
            object
                .Get(w!("CurrentBrightness"), 0, &mut val, None, None)
                .map_err(|e| format!("CurrentBrightness okunamadı: {e}"))?;
            brightness_percent(&val)
        }
    }

    pub fn get_brightness(&self, target: &str) -> Result<(u32, String), String> {
        let (object, instance) = self.active_instance(
            "SELECT CurrentBrightness, InstanceName FROM WmiMonitorBrightness WHERE Active = TRUE",
            |instance| matches_monitor_path(target, instance),
            Instant::now() + WMI_QUERY_TIMEOUT,
        )?;
        Ok((Self::read_brightness(&object)?, instance))
    }

    pub fn request_brightness(
        &self,
        target_id: &str,
        percent: u32,
        range: BrightnessRange,
    ) -> Result<BrightnessWrite, String> {
        let target = edid::resolve_target(target_id)?;
        if !target.is_internal {
            return Err("WMI hedefi dahili ekran değil".to_string());
        }
        let (reading, instance_name) = self.active_instance(
            "SELECT CurrentBrightness, InstanceName, Level FROM WmiMonitorBrightness WHERE Active = TRUE",
            |name| matches_monitor_path(target_id, name),
            Instant::now() + WMI_QUERY_TIMEOUT,
        )?;
        let supported = supported_levels(&reading).unwrap_or_default();
        let Some(level) = nearest_level(percent, &supported, range) else {
            return Ok(BrightnessWrite::Failed(
                format!(
                    "WMI ekranı %{}–%{} aralığında bir parlaklık seviyesi desteklemiyor",
                    range.min, range.max
                )
                .into(),
            ));
        };
        let current = Self::read_brightness(&reading).ok();
        let step = zero_transition_step(current, level, &supported, range);
        let (instance, _) = self.active_instance(
            "SELECT * FROM WmiMonitorBrightnessMethods WHERE Active = TRUE",
            |name| name.eq_ignore_ascii_case(&instance_name),
            Instant::now() + WMI_QUERY_TIMEOUT,
        )?;
        unsafe {
            let services = self
                .services
                .as_ref()
                .ok_or_else(|| "WMI bağlantısı kapalı".to_string())?;
            let relpath_prop: Vec<u16> = "__RELPATH\0".encode_utf16().collect();
            let mut relpath_var = VARIANT::default();
            instance
                .Get(
                    PCWSTR(relpath_prop.as_ptr()),
                    0,
                    &mut relpath_var,
                    None,
                    None,
                )
                .map_err(|e| format!("__RELPATH alınamadı: {e}"))?;
            let relpath = BSTR::try_from(&relpath_var)
                .map_err(|e| format!("__RELPATH dönüştürülemedi: {e}"))?;

            let class_name = BSTR::from("WmiMonitorBrightnessMethods");
            let mut class_obj: Option<IWbemClassObject> = None;
            services
                .GetObject(
                    &class_name,
                    Default::default(),
                    None,
                    Some(&mut class_obj),
                    None,
                )
                .map_err(|e| format!("WmiMonitorBrightnessMethods sınıfı alınamadı: {e}"))?;
            let class_obj = class_obj.ok_or_else(|| "WMI sınıfı boş".to_string())?;

            let method_wide: Vec<u16> = "WmiSetBrightness\0".encode_utf16().collect();
            let mut in_params_def: Option<IWbemClassObject> = None;
            class_obj
                .GetMethod(
                    PCWSTR(method_wide.as_ptr()),
                    0,
                    &mut in_params_def,
                    std::ptr::null_mut(),
                )
                .map_err(|e| format!("WmiSetBrightness metodu alınamadı: {e}"))?;
            let in_params_def =
                in_params_def.ok_or_else(|| "WmiSetBrightness parametre tanımı boş".to_string())?;

            let in_params = in_params_def
                .SpawnInstance(0)
                .map_err(|e| format!("Parametre örneği oluşturulamadı: {e}"))?;

            let timeout_wide: Vec<u16> = "Timeout\0".encode_utf16().collect();
            let brightness_wide: Vec<u16> = "Brightness\0".encode_utf16().collect();

            // WMI COM Put() maps CIM_UINT32 -> VT_I4 (i32) and CIM_UINT8 -> VT_UI1 (u8)
            let timeout_var = VARIANT::from(0i32);
            in_params
                .Put(PCWSTR(timeout_wide.as_ptr()), 0, &timeout_var, 0)
                .map_err(|e| format!("Timeout parametresi ayarlanamadı: {e}"))?;

            let method_bstr = BSTR::from("WmiSetBrightness");
            let write_level = |level: u8| -> Result<(), String> {
                let brightness = VARIANT::from(level);
                in_params
                    .Put(PCWSTR(brightness_wide.as_ptr()), 0, &brightness, 0)
                    .map_err(|e| format!("Brightness parametresi ayarlanamadı: {e}"))?;
                verify_binding(target_id, &target)?;
                let mut output = None;
                services
                    .ExecMethod(
                        &relpath,
                        &method_bstr,
                        Default::default(),
                        None,
                        &in_params,
                        Some(&mut output),
                        None,
                    )
                    .map_err(|error| format!("WmiSetBrightness çağrısı başarısız: {error}"))?;

                let status = output.and_then(|output| {
                    let mut status = VARIANT::default();
                    output
                        .Get(w!("ReturnValue"), 0, &mut status, None, None)
                        .ok()?;
                    method_status(&status)
                });
                if let Some(code) = status.filter(|&code| code != 0) {
                    return Err(format!("WmiSetBrightness hata kodu: {code}"));
                }
                Ok(())
            };

            if let Some(step) = step {
                let confirmed = write_level(step)
                    .map_err(BrightnessWriteError::from)
                    .and_then(|()| {
                        self.confirm_brightness(
                            target_id,
                            &target,
                            &instance_name,
                            u32::from(step),
                            Duration::ZERO,
                        )
                    });
                match confirmed {
                    // The driver can report the step before it has finished applying it.
                    Ok(_) => std::thread::sleep(ZERO_STEP_SETTLE_TIME),
                    Err(error) => return Ok(BrightnessWrite::Failed(error)),
                }
            }
            if let Err(message) = write_level(level) {
                // The provider may already have acted. Do not reconnect and resend.
                return Ok(BrightnessWrite::Failed(BrightnessWriteError {
                    message,
                    observed: step.map(u32::from),
                }));
            }
        }
        // A successful method call still needs confirmation from CurrentBrightness.
        Ok(BrightnessWrite::ReadBack {
            target,
            instance: instance_name,
            expected: level.into(),
            stable_for: if level == 0 || current == Some(0) {
                ZERO_STABLE_TIME
            } else {
                Duration::ZERO
            },
        })
    }

    pub fn complete_brightness(&self, write: BrightnessWrite) -> Result<u32, BrightnessWriteError> {
        match write {
            BrightnessWrite::Failed(error) => Err(error),
            BrightnessWrite::ReadBack {
                target,
                instance,
                expected,
                stable_for,
            } => {
                let id = target
                    .target_id
                    .as_deref()
                    .ok_or_else(|| "WMI monitör kimliği bulunamadı".to_string())?;
                self.confirm_brightness(id, &target, &instance, expected, stable_for)
            }
        }
    }

    fn confirm_brightness(
        &self,
        id: &str,
        target: &EnumeratedDisplay,
        instance: &str,
        expected: u32,
        stable_for: Duration,
    ) -> Result<u32, BrightnessWriteError> {
        poll_brightness(
            expected,
            READBACK_TIMEOUT,
            READBACK_INTERVAL,
            stable_for,
            |deadline| {
                verify_binding(id, target)?;
                let (object, current_instance) = self.active_instance(
                "SELECT CurrentBrightness, InstanceName FROM WmiMonitorBrightness WHERE Active = TRUE",
                |name| matches_monitor_path(id, name),
                deadline,
            )?;
                if !current_instance.eq_ignore_ascii_case(instance) {
                    return Err("Aktif WMI monitör örneği değişti".to_string());
                }
                let brightness = Self::read_brightness(&object)?;
                verify_binding(id, target)?;
                Ok(brightness)
            },
        )
    }
}

fn poll_brightness(
    expected: u32,
    timeout: Duration,
    interval: Duration,
    stable_for: Duration,
    mut read: impl FnMut(Instant) -> Result<u32, String>,
) -> Result<u32, BrightnessWriteError> {
    let deadline = Instant::now() + timeout;
    let mut observed = None;
    let mut last_error = "zaman aşımı".to_string();
    let mut matched_since = None;
    while Instant::now() < deadline {
        match read(deadline) {
            Ok(actual) => {
                observed = Some(actual);
                if actual == expected {
                    if matched_since.get_or_insert_with(Instant::now).elapsed() >= stable_for {
                        return Ok(actual);
                    }
                } else {
                    matched_since = None;
                }
            }
            Err(error) => {
                matched_since = None;
                last_error = error;
            }
        }
        std::thread::sleep(interval.min(deadline.saturating_duration_since(Instant::now())));
    }
    let detail = match observed {
        Some(actual) if actual == expected => "değer sabit kalmadı".to_string(),
        Some(actual) => format!("okunan %{actual}"),
        None => last_error,
    };
    Err(BrightnessWriteError {
        message: format!("WMI parlaklık değişikliği doğrulanamadı: istenen %{expected}, {detail}"),
        observed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{E_FAIL, S_FALSE, S_OK};

    #[test]
    fn zero_transition_only_steps_through_supported_in_range_one_percent() {
        let full = BrightnessRange::default();
        let supported = [0, 1, 42, 100];
        assert_eq!(zero_transition_step(Some(42), 0, &supported, full), Some(1));
        assert_eq!(zero_transition_step(Some(0), 42, &supported, full), Some(1));
        for (current, target) in [(Some(0), 1), (Some(1), 0), (Some(42), 100), (None, 0)] {
            assert_eq!(
                zero_transition_step(current, target, &supported, full),
                None
            );
        }
        assert_eq!(zero_transition_step(Some(42), 0, &[0, 42], full), None);
        let limited = BrightnessRange { min: 10, max: 100 };
        assert_eq!(zero_transition_step(Some(0), 42, &supported, limited), None);
    }

    #[test]
    fn readback_waits_for_the_supported_level() {
        let target = nearest_level(47, &[40, 50, 60], BrightnessRange::default()).unwrap();
        let mut readings = [Err("geçersiz".to_string()), Ok(40), Ok(50)].into_iter();
        let actual = poll_brightness(
            target.into(),
            Duration::from_secs(1),
            Duration::from_millis(1),
            Duration::ZERO,
            |_| readings.next().unwrap(),
        )
        .unwrap();
        assert_eq!(actual, 50);
    }

    #[test]
    fn readback_reports_observed_level_when_maximum_request_does_not_apply() {
        let error = poll_brightness(
            100,
            Duration::from_millis(20),
            Duration::from_millis(5),
            Duration::ZERO,
            |_| Ok(50),
        )
        .unwrap_err();
        assert_eq!(error.observed, Some(50));
        assert!(error.message.contains("okunan %50"));
    }

    #[test]
    fn zero_readback_waits_after_the_value_rebounds() {
        let mut samples = [0, 1, 0].into_iter();
        let level = poll_brightness(
            0,
            Duration::from_secs(1),
            Duration::from_millis(5),
            Duration::from_millis(15),
            |_| Ok(samples.next().unwrap_or(0)),
        )
        .unwrap();
        assert_eq!(level, 0);
        assert_eq!(samples.next(), None);
    }

    #[test]
    fn wmi_rounding_respects_both_brightness_limits() {
        let range = BrightnessRange { min: 41, max: 89 };
        let levels = [40, 50, 80, 90];
        assert_eq!(nearest_level(41, &levels, range), Some(50));
        assert_eq!(nearest_level(89, &levels, range), Some(80));
        assert_eq!(nearest_level(70, &[40, 90], range), None);
        assert_eq!(nearest_level(100, &[], range), Some(89));
    }

    #[test]
    fn readback_does_not_coerce_invalid_samples() {
        assert_eq!(brightness_percent(&VARIANT::from(40u8)), Ok(40));
        assert!(brightness_percent(&VARIANT::from(255u8)).is_err());
        assert!(brightness_percent(&VARIANT::from(-1i32)).is_err());
        assert!(brightness_percent(&VARIANT::default()).is_err());
        assert!(brightness_percent(&VARIANT::from(BSTR::from("0"))).is_err());
    }

    #[test]
    fn wmi_instance_must_match_the_physical_target() {
        let target = r"\\?\display#abc1234#5&123&0&uid123#{guid}";
        assert!(matches_monitor_path(
            target,
            r"DISPLAY\ABC1234\5&123&0&UID123_0"
        ));
        assert!(matches_monitor_path(
            target,
            r"DISPLAY\ABC1234\5&123&0&UID123"
        ));
        assert!(!matches_monitor_path(
            target,
            r"DISPLAY\ABC1234\5&123&0&UID1234_0"
        ));
        assert!(!matches_monitor_path(
            target,
            r"DISPLAY\ABC1234\5&123&0&UID123_other"
        ));
    }

    #[test]
    fn wmi_method_requires_numeric_zero_status() {
        assert_eq!(method_status(&VARIANT::from(0i32)), Some(0));
        assert_eq!(method_status(&VARIANT::from(0u32)), Some(0));
        assert_eq!(method_status(&VARIANT::from(7u32)), Some(7));
        assert_eq!(method_status(&VARIANT::default()), None);
    }

    #[test]
    fn check_wmi_next_handles_ok_timeout_empty_and_error() {
        assert!(check_wmi_next(S_OK, 1, "missing").is_ok());

        let timeout_err = check_wmi_next(HRESULT(WBEM_S_TIMEDOUT.0), 0, "missing").unwrap_err();
        assert!(timeout_err.contains("zaman aşımı"));

        let empty_err = check_wmi_next(S_FALSE, 0, "missing").unwrap_err();
        assert_eq!(empty_err, "missing");

        let fail_err = check_wmi_next(E_FAIL, 0, "missing").unwrap_err();
        assert!(fail_err.contains("okunamadı"));
    }
}
