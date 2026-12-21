use windows::core::{BSTR, HRESULT, PCWSTR, VARIANT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket, CoUninitialize,
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_S_TIMEDOUT,
};

const RPC_C_AUTHN_WINNT: u32 = 10;
const RPC_C_AUTHZ_NONE: u32 = 0;
pub const WMI_QUERY_TIMEOUT_MS: i32 = 2_500;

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

    pub fn get_brightness(&self) -> Result<u32, String> {
        unsafe {
            let services = self
                .services
                .as_ref()
                .ok_or_else(|| "WMI bağlantısı kapalı".to_string())?;
            let wql = BSTR::from("WQL");
            let query = BSTR::from("SELECT CurrentBrightness FROM WmiMonitorBrightness");
            let enumerator = services
                .ExecQuery(
                    &wql,
                    &query,
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None,
                )
                .map_err(|e| format!("WMI parlaklık sorgusu başarısız: {e}"))?;

            let mut objs: [Option<IWbemClassObject>; 1] = [None];
            let mut returned = 0u32;
            let hr = enumerator.Next(WMI_QUERY_TIMEOUT_MS, &mut objs, &mut returned);
            check_wmi_next(
                hr,
                returned,
                "Dahili ekran için WMI parlaklık desteği bulunamadı",
            )?;

            let obj = objs[0]
                .as_ref()
                .ok_or_else(|| "WMI nesnesi boş".to_string())?;

            let prop_name: Vec<u16> = "CurrentBrightness\0".encode_utf16().collect();
            let mut val = VARIANT::default();
            obj.Get(PCWSTR(prop_name.as_ptr()), 0, &mut val, None, None)
                .map_err(|e| format!("CurrentBrightness okunamadı: {e}"))?;

            if let Ok(v) = u32::try_from(&val) {
                return Ok(v.min(100));
            }
            if let Ok(v) = i32::try_from(&val) {
                return Ok(v.clamp(0, 100) as u32);
            }
            if let Ok(v) = val.to_string().trim().parse::<u32>() {
                return Ok(v.min(100));
            }

            Err("CurrentBrightness değeri çözümlenemedi".to_string())
        }
    }

    pub fn set_brightness(&self, percent: u32) -> Result<(), String> {
        let level = percent.min(100) as u8;
        unsafe {
            let services = self
                .services
                .as_ref()
                .ok_or_else(|| "WMI bağlantısı kapalı".to_string())?;
            let wql = BSTR::from("WQL");
            let query = BSTR::from("SELECT * FROM WmiMonitorBrightnessMethods");
            let enumerator = services
                .ExecQuery(
                    &wql,
                    &query,
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None,
                )
                .map_err(|e| format!("WmiMonitorBrightnessMethods sorgusu başarısız: {e}"))?;

            let mut objs: [Option<IWbemClassObject>; 1] = [None];
            let mut returned = 0u32;
            let hr = enumerator.Next(WMI_QUERY_TIMEOUT_MS, &mut objs, &mut returned);
            check_wmi_next(hr, returned, "WmiMonitorBrightnessMethods bulunamadı")?;

            let instance = objs[0]
                .as_ref()
                .ok_or_else(|| "WMI metod nesnesi boş".to_string())?;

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
            let brightness_var = VARIANT::from(level);

            in_params
                .Put(PCWSTR(timeout_wide.as_ptr()), 0, &timeout_var, 0)
                .map_err(|e| format!("Timeout parametresi ayarlanamadı: {e}"))?;
            in_params
                .Put(PCWSTR(brightness_wide.as_ptr()), 0, &brightness_var, 0)
                .map_err(|e| format!("Brightness parametresi ayarlanamadı: {e}"))?;

            let method_bstr = BSTR::from("WmiSetBrightness");
            services
                .ExecMethod(
                    &relpath,
                    &method_bstr,
                    Default::default(),
                    None,
                    &in_params,
                    None,
                    None,
                )
                .map_err(|e| format!("WmiSetBrightness çağrısı başarısız: {e}"))?;

            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{E_FAIL, S_FALSE, S_OK};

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
