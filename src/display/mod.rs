pub mod ddcci;
pub mod edid;
pub mod gamma;
pub mod wmi;

use crate::config::{AppConfig, ConfigStore};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use wmi::WmiBrightnessClient;

const DDC_MIN_INTERVAL: Duration = Duration::from_millis(45);
const CONFIG_SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
const WORKER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(4);
const GAMMA_RESTORE_GRACE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    Wmi,
    DdcCi,
    SoftwareGamma,
    Unavailable,
}

impl BackendKind {
    pub fn label(self) -> &'static str {
        match self {
            BackendKind::Wmi => "WMI (Donanım)",
            BackendKind::DdcCi => "DDC/CI (Donanım)",
            BackendKind::SoftwareGamma => "Yazılım Karartma",
            BackendKind::Unavailable => "Bağlantı Yok",
        }
    }
}

#[derive(Debug, Clone)]
pub struct MonitorState {
    pub id: String,
    pub gdi_device_name: String,
    pub target_verified: bool,
    pub hmonitor_raw: isize,
    pub friendly_name: String,
    pub connection_type: String,
    pub is_internal: bool,
    pub is_primary: bool,
    pub backend: BackendKind,
    pub software_mode: bool,
    pub software_boost: u32,
    gamma_applied: bool,
    pub brightness: u32,
    pub brightness_range: Option<ddcci::DdcRange>,
    pub contrast: Option<u32>,
    pub contrast_range: Option<ddcci::DdcRange>,
    pub wmi_instance: Option<String>,
    pub status_note: Option<String>,
}

impl MonitorState {
    pub fn write_ddc_brightness(&self, percent: u32) -> Result<(), String> {
        self.write_ddc(
            percent,
            self.brightness_range,
            ddcci::read_brightness,
            ddcci::write_brightness,
        )
    }

    fn write_ddc_contrast(&self, percent: u32) -> Result<(), String> {
        self.write_ddc(
            percent,
            self.contrast_range,
            ddcci::read_contrast,
            ddcci::write_contrast,
        )
    }

    fn write_ddc(
        &self,
        percent: u32,
        cached_range: Option<ddcci::DdcRange>,
        read: fn(isize) -> Result<ddcci::DdcValue, String>,
        write: fn(&edid::EnumeratedDisplay, u32, ddcci::DdcRange) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut target = edid::resolve_target(&self.id)?;
        if let Some(range) = cached_range {
            if target.hmonitor_raw == self.hmonitor_raw
                && target.gdi_device_name == self.gdi_device_name
            {
                if let Err(error) = write(&target, percent, range) {
                    let rebound = edid::resolve_target(&self.id)?;
                    if rebound.hmonitor_raw == target.hmonitor_raw
                        && rebound.gdi_device_name == target.gdi_device_name
                    {
                        return Err(error);
                    }
                    target = rebound;
                } else {
                    return Ok(());
                }
            }
        }
        let range = read(target.hmonitor_raw)?.range;
        write(&target, percent, range)
    }
}

#[derive(Debug, Clone, Default)]
pub struct SharedDisplayState {
    pub monitors: Vec<MonitorState>,
    pub scanning: bool,
    brightness_seq: HashMap<String, u64>,
    contrast_seq: HashMap<String, u64>,
}

enum WorkerCommand {
    Refresh,
    SetBrightness { id: String, percent: u32, seq: u64 },
    SetContrast { id: String, percent: u32, seq: u64 },
    SetSoftwareMode { id: String, enabled: bool },
    SetSoftwareBoost { id: String, level: u32 },
    Shutdown,
}

pub struct DisplayController {
    shared: Arc<Mutex<SharedDisplayState>>,
    tx: Sender<WorkerCommand>,
    worker_handle: Option<thread::JoinHandle<()>>,
    stopping: Arc<AtomicBool>,
    gamma: Arc<gamma::GammaEffects>,
}

impl DisplayController {
    pub fn start(config: ConfigStore, on_update: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Mutex::new(SharedDisplayState {
            monitors: Vec::new(),
            scanning: true,
            ..Default::default()
        }));
        let (tx, rx) = mpsc::channel::<WorkerCommand>();

        let shared_worker = Arc::clone(&shared);
        let stopping = Arc::new(AtomicBool::new(false));
        let worker_stopping = Arc::clone(&stopping);
        let gamma = Arc::new(gamma::GammaEffects::default());
        let worker_gamma = Arc::clone(&gamma);
        let worker_handle = thread::Builder::new()
            .name("display-worker".to_string())
            .spawn(move || {
                Worker::new(
                    shared_worker,
                    config,
                    Box::new(on_update),
                    worker_stopping,
                    worker_gamma,
                )
                .run(rx);
            })
            .expect("Display worker thread başlatılamadı");

        // Kick off initial scan immediately
        let _ = tx.send(WorkerCommand::Refresh);

        Self {
            shared,
            tx,
            worker_handle: Some(worker_handle),
            stopping,
            gamma,
        }
    }

    pub fn snapshot(&self) -> SharedDisplayState {
        self.shared.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn refresh(&self) {
        if let Ok(mut g) = self.shared.lock() {
            g.scanning = true;
        }
        let _ = self.tx.send(WorkerCommand::Refresh);
    }

    /// Returns a thread-safe callback that triggers a background monitor refresh directly,
    /// allowing tray menu actions to refresh even while the UI window is hidden.
    pub fn refresh_trigger(&self) -> impl Fn() + Send + Sync + 'static {
        let shared = Arc::clone(&self.shared);
        let tx = Mutex::new(self.tx.clone());
        move || {
            if let Ok(mut g) = shared.lock() {
                g.scanning = true;
            }
            if let Ok(sender) = tx.lock() {
                let _ = sender.send(WorkerCommand::Refresh);
            }
        }
    }

    pub fn set_brightness(&self, id: &str, percent: u32) {
        let clamped = percent.min(100);
        let mut seq = 0u64;
        // Optimistic update for zero-lag slider UI
        if let Ok(mut g) = self.shared.lock() {
            let entry = g.brightness_seq.entry(id.to_string()).or_insert(0);
            *entry = entry.wrapping_add(1);
            seq = *entry;
            if let Some(m) = g.monitors.iter_mut().find(|m| m.id == id) {
                m.brightness = clamped;
            }
        }
        let _ = self.tx.send(WorkerCommand::SetBrightness {
            id: id.to_string(),
            percent: clamped,
            seq,
        });
    }

    pub fn set_contrast(&self, id: &str, percent: u32) {
        let clamped = percent.min(100);
        let mut seq = 0u64;
        if let Ok(mut g) = self.shared.lock() {
            let entry = g.contrast_seq.entry(id.to_string()).or_insert(0);
            *entry = entry.wrapping_add(1);
            seq = *entry;
            if let Some(m) = g.monitors.iter_mut().find(|m| m.id == id) {
                m.contrast = Some(clamped);
            }
        }
        let _ = self.tx.send(WorkerCommand::SetContrast {
            id: id.to_string(),
            percent: clamped,
            seq,
        });
    }

    pub fn set_software_mode(&self, id: &str, enabled: bool) {
        let _ = self.tx.send(WorkerCommand::SetSoftwareMode {
            id: id.to_string(),
            enabled,
        });
    }

    pub fn set_software_boost(&self, id: &str, level: u32) {
        let _ = self.tx.send(WorkerCommand::SetSoftwareBoost {
            id: id.to_string(),
            level: level.min(gamma::MAX_BOOST_LEVEL),
        });
    }

    fn begin_shutdown(&self) {
        if !self.stopping.swap(true, Ordering::AcqRel) {
            let _ = self.tx.send(WorkerCommand::Shutdown);
        }
    }

    /// Waits for worker cleanup and COM release. Idempotent.
    pub fn shutdown(&mut self) {
        if let Some(handle) = self.worker_handle.take() {
            self.begin_shutdown();
            let (finished, waiting) = mpsc::channel();
            let gamma = Arc::clone(&self.gamma);
            let watchdog = thread::spawn(move || {
                watch_shutdown(
                    waiting,
                    WORKER_SHUTDOWN_TIMEOUT,
                    GAMMA_RESTORE_GRACE,
                    move || gamma.stop_and_restore(),
                    force_shutdown,
                );
            });
            let _ = handle.join();
            drop(finished);
            // Keep the controller and main's display writer alive until any
            // emergency restore has completed or the deadline terminates us.
            let _ = watchdog.join();
        }
    }
}

fn force_shutdown() {
    use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    // ExitProcess can wait on DLL detach while a stalled driver holds a lock.
    unsafe {
        let _ = TerminateProcess(GetCurrentProcess(), 1);
    }
    std::process::exit(1);
}

fn watch_shutdown(
    finished: Receiver<()>,
    before_restore: Duration,
    restore_grace: Duration,
    restore: impl FnOnce() + Send + 'static,
    on_timeout: impl FnOnce(),
) {
    let deadline = Instant::now() + before_restore + restore_grace;
    if finished.recv_timeout(before_restore) != Err(mpsc::RecvTimeoutError::Timeout) {
        return;
    }
    // Restoration can block on the gamma lock or a driver. Keep the deadline
    // on this thread, which never calls into either of them.
    let (restore_done, restore_waiting) = mpsc::channel::<()>();
    let _ = thread::Builder::new()
        .name("gamma-restore".into())
        .spawn(move || {
            restore();
            drop(restore_done);
        });
    if finished.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        == Err(mpsc::RecvTimeoutError::Timeout)
        || restore_waiting.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            == Err(mpsc::RecvTimeoutError::Timeout)
    {
        on_timeout();
    }
}

impl Drop for DisplayController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Probes every active display and determines the best available brightness backend.
pub fn probe_all_monitors(
    wmi_client: Option<&WmiBrightnessClient>,
    config: &AppConfig,
) -> Vec<MonitorState> {
    probe_with_diagnostics(wmi_client, config, |_, _| {})
}

pub fn probe_with_diagnostics(
    wmi_client: Option<&WmiBrightnessClient>,
    config: &AppConfig,
    mut report: impl FnMut(&str, std::fmt::Arguments<'_>),
) -> Vec<MonitorState> {
    let displays = edid::enumerate_displays();
    let mut target_counts = HashMap::new();
    for id in displays
        .iter()
        .filter_map(|display| display.target_id.as_ref())
    {
        *target_counts.entry(id.clone()).or_insert(0) += 1;
    }
    let mut results = Vec::with_capacity(displays.len());

    for d in displays {
        let target_id = d.target_id.filter(|id| target_counts.get(id) == Some(&1));
        report(
            &d.gdi_device_name,
            format_args!(
                "{} | {} | hedef: {}",
                d.friendly_name,
                d.connection_type,
                target_id.as_deref().unwrap_or("doğrulanamadı"),
            ),
        );
        let id = target_id
            .clone()
            .unwrap_or_else(|| format!("unidentified:{}", d.gdi_device_name));
        let force_software = target_id.is_some()
            && config
                .software_dimming_monitors
                .get(&id)
                .copied()
                .unwrap_or(false);
        let saved_sw = config.software_brightness.get(&id).copied();
        let saved_boost = target_id.as_ref().map_or(0, |id| config.boost_for(id));

        let mut hw_backend = BackendKind::Unavailable;
        let mut hw_brightness: Option<u32> = None;
        let mut brightness_range = None;
        let mut wmi_instance = None;
        let mut contrast = None;
        let mut note: Option<String> = None;

        // Internal laptop panel -> WMI first
        if d.is_internal && target_id.is_some() {
            let reading = wmi_client.map(|c| c.get_brightness(&id));
            report(
                &d.gdi_device_name,
                format_args!("WMI parlaklık: {reading:?}"),
            );
            match reading {
                Some(Ok((level, instance))) => {
                    hw_backend = BackendKind::Wmi;
                    hw_brightness = Some(level);
                    wmi_instance = Some(instance);
                }
                Some(Err(e)) => note = Some(e),
                None => note = Some("WMI servisine bağlanılamadı".to_string()),
            }
        }

        // External monitors (or internal panels without WMI) -> DDC/CI (VCP 0x10 + 0x12)
        if target_id.is_none() {
            note = Some("Monitör kimliği doğrulanamadı — Yenile'ye basın".to_string());
        } else if hw_backend == BackendKind::Unavailable {
            let reading = ddcci::read_brightness(d.hmonitor_raw);
            report(
                &d.gdi_device_name,
                format_args!("DDC/CI parlaklık: {reading:?}"),
            );
            match reading {
                Ok(ddc) => {
                    hw_backend = BackendKind::DdcCi;
                    hw_brightness = Some(ddc.percent);
                    brightness_range = Some(ddc.range);
                    note = None;
                }
                Err(e) => {
                    if note.is_none() {
                        note = Some(e);
                    }
                }
            }
            let reading = ddcci::read_contrast(d.hmonitor_raw);
            report(
                &d.gdi_device_name,
                format_args!("DDC/CI kontrast: {reading:?}"),
            );
            contrast = reading.ok();
        }

        let (backend, brightness, status_note) = if force_software {
            (BackendKind::SoftwareGamma, saved_sw.unwrap_or(100), None)
        } else if hw_backend == BackendKind::Unavailable {
            (BackendKind::Unavailable, saved_sw.unwrap_or(100), note)
        } else {
            (hw_backend, hw_brightness.unwrap_or(100), None)
        };

        results.push(MonitorState {
            id,
            gdi_device_name: d.gdi_device_name,
            target_verified: target_id.is_some(),
            hmonitor_raw: d.hmonitor_raw,
            friendly_name: d.friendly_name,
            connection_type: d.connection_type,
            is_internal: d.is_internal,
            is_primary: d.is_primary,
            backend,
            software_mode: force_software,
            software_boost: saved_boost,
            gamma_applied: false,
            brightness: brightness.min(100),
            brightness_range,
            contrast: contrast.map(|c| c.percent),
            contrast_range: contrast.map(|c| c.range),
            wmi_instance,
            status_note,
        });
    }

    results
}

fn with_wmi_reconnect<T, C, Connect, Op>(
    client: &mut Option<C>,
    mut connect: Connect,
    mut op: Op,
) -> Result<T, String>
where
    Connect: FnMut() -> Result<C, String>,
    Op: FnMut(&C) -> Result<T, String>,
{
    if client.is_none() {
        *client = connect().ok();
    }
    let Some(c) = client.as_ref() else {
        return Err("WMI bağlantısı yok".to_string());
    };
    match op(c) {
        Ok(v) => Ok(v),
        Err(first_err) => {
            // Drop stale COM proxy first so CoUninitialize balances before reconnecting
            *client = None;
            match connect() {
                Ok(fresh) => match op(&fresh) {
                    Ok(v) => {
                        *client = Some(fresh);
                        Ok(v)
                    }
                    Err(retry_err) => Err(retry_err),
                },
                Err(_) => Err(first_err),
            }
        }
    }
}

struct Worker {
    shared: Arc<Mutex<SharedDisplayState>>,
    config: ConfigStore,
    on_update: Box<dyn Fn() + Send>,
    wmi_client: Option<WmiBrightnessClient>,
    monitors: Vec<MonitorState>,
    pending_brightness: HashMap<String, (u32, u64)>,
    pending_contrast: HashMap<String, (u32, u64)>,
    pending_boost: HashMap<String, u32>,
    applied_brightness_seq: HashMap<String, u64>,
    applied_contrast_seq: HashMap<String, u64>,
    last_ddc_write: HashMap<String, Instant>,
    config_dirty_since: Option<Instant>,
    need_refresh: bool,
    stopping: Arc<AtomicBool>,
    gamma: Arc<gamma::GammaEffects>,
}

fn gamma_ramp_is_active(dim_percent: Option<u32>, boost_level: u32) -> bool {
    boost_level.min(gamma::MAX_BOOST_LEVEL) > 0
        || dim_percent
            .map(|percent| percent.min(100) < 100)
            .unwrap_or(false)
}

fn record_gamma_result(
    monitor: &mut MonitorState,
    result: Result<(), String>,
    active_on_success: bool,
) {
    match result {
        Ok(()) => {
            monitor.gamma_applied = active_on_success;
            monitor.status_note = None;
        }
        Err(err) => monitor.status_note = Some(err),
    }
}

fn preserve_gamma_tracking(previous: &HashMap<String, bool>, monitors: &mut [MonitorState]) {
    for monitor in monitors {
        monitor.gamma_applied = previous.get(&monitor.id).copied().unwrap_or(false);
    }
}

impl Worker {
    fn new(
        shared: Arc<Mutex<SharedDisplayState>>,
        config: ConfigStore,
        on_update: Box<dyn Fn() + Send>,
        stopping: Arc<AtomicBool>,
        gamma: Arc<gamma::GammaEffects>,
    ) -> Self {
        Self {
            shared,
            config,
            on_update,
            wmi_client: WmiBrightnessClient::connect().ok(),
            monitors: Vec::new(),
            pending_brightness: HashMap::new(),
            pending_contrast: HashMap::new(),
            pending_boost: HashMap::new(),
            applied_brightness_seq: HashMap::new(),
            applied_contrast_seq: HashMap::new(),
            last_ddc_write: HashMap::new(),
            config_dirty_since: None,
            need_refresh: false,
            stopping,
            gamma,
        }
    }

    fn has_pending(&self) -> bool {
        !self.pending_brightness.is_empty()
            || !self.pending_contrast.is_empty()
            || self.config_dirty_since.is_some()
    }

    fn run(mut self, rx: Receiver<WorkerCommand>) {
        'worker: loop {
            // Block if idle; otherwise poll briefly so throttled writes get flushed
            let cmd_opt = if self.has_pending() {
                match rx.recv_timeout(Duration::from_millis(15)) {
                    Ok(cmd) => Some(cmd),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match rx.recv() {
                    Ok(cmd) => Some(cmd),
                    Err(_) => break, // UI side dropped the channel
                }
            };

            let mut command = cmd_opt;
            while let Some(next) = command {
                if matches!(next, WorkerCommand::Shutdown) {
                    break 'worker;
                }
                self.handle(next);
                command = rx.try_recv().ok();
            }

            if self.need_refresh && !self.stopping.load(Ordering::Acquire) {
                self.need_refresh = false;
                self.refresh();
            }

            self.flush_brightness(false);
            self.flush_contrast(false);
            self.flush_boost();
            self.flush_debounced_config(false);
        }

        self.flush_brightness(true);
        self.flush_contrast(true);
        self.flush_boost();
        self.cleanup();
    }

    fn handle(&mut self, cmd: WorkerCommand) {
        match cmd {
            WorkerCommand::Refresh => self.need_refresh = true,
            WorkerCommand::SetBrightness { id, percent, seq } => {
                self.pending_brightness.insert(id, (percent.min(100), seq));
            }
            WorkerCommand::SetContrast { id, percent, seq } => {
                self.pending_contrast.insert(id, (percent.min(100), seq));
            }
            WorkerCommand::SetSoftwareMode { id, enabled } => self.set_software_mode(&id, enabled),
            WorkerCommand::SetSoftwareBoost { id, level } => {
                self.pending_boost.insert(id, level);
            }
            WorkerCommand::Shutdown => unreachable!("shutdown handled by the worker loop"),
        }
    }

    fn publish_all(&self) {
        if let Ok(mut g) = self.shared.lock() {
            g.monitors = self
                .monitors
                .iter()
                .map(|monitor| self.merge_monitor(monitor, &g))
                .collect();
            g.scanning = false;
        }
        (self.on_update)();
    }

    fn publish_one(&self, idx: usize) {
        let m = &self.monitors[idx];
        if let Ok(mut g) = self.shared.lock() {
            let merged = self.merge_monitor(m, &g);
            if let Some(current) = g.monitors.iter_mut().find(|current| current.id == m.id) {
                *current = merged;
            }
        }
        (self.on_update)();
    }

    fn merge_monitor(&self, m: &MonitorState, shared: &SharedDisplayState) -> MonitorState {
        let mut merged = m.clone();
        let Some(current) = shared.monitors.iter().find(|current| current.id == m.id) else {
            return merged;
        };
        let applied_b = self.applied_brightness_seq.get(&m.id).copied().unwrap_or(0);
        let applied_c = self.applied_contrast_seq.get(&m.id).copied().unwrap_or(0);
        let has_pending_b = self.pending_brightness.contains_key(&m.id);
        let has_pending_c = self.pending_contrast.contains_key(&m.id);

        let latest_b = shared.brightness_seq.get(&m.id).copied().unwrap_or(0);
        let latest_c = shared.contrast_seq.get(&m.id).copied().unwrap_or(0);
        if m.backend != BackendKind::Unavailable && (has_pending_b || latest_b > applied_b) {
            merged.brightness = current.brightness;
        }
        if m.contrast.is_some() && (has_pending_c || latest_c > applied_c) {
            merged.contrast = current.contrast.or(m.contrast);
        }
        merged
    }

    fn refresh(&mut self) {
        if self.wmi_client.is_none() {
            self.wmi_client = WmiBrightnessClient::connect().ok();
        }
        let cfg = self.config.snapshot();
        let previous_gamma_state: HashMap<String, bool> = self
            .monitors
            .iter()
            .map(|m| (m.id.clone(), m.gamma_applied))
            .collect();
        self.monitors = probe_all_monitors(self.wmi_client.as_ref(), &cfg);
        preserve_gamma_tracking(&previous_gamma_state, &mut self.monitors);

        // If an internal panel failed hardware probing, drop the potentially stale WMI COM proxy
        // and reconnect once (e.g. after Winmgmt service restart or sleep/wake).
        let internal_failed = self
            .monitors
            .iter()
            .any(|m| m.is_internal && !m.software_mode && m.backend == BackendKind::Unavailable);
        if internal_failed {
            self.wmi_client = None;
            self.wmi_client = WmiBrightnessClient::connect().ok();
            if self.wmi_client.is_some() {
                self.monitors = probe_all_monitors(self.wmi_client.as_ref(), &cfg);
                preserve_gamma_tracking(&previous_gamma_state, &mut self.monitors);
            }
        }

        // Re-apply software dimming and/or boost (gamma ramps are lost on reboot, display change or sleep)
        for m in self
            .monitors
            .iter_mut()
            .filter(|m| m.software_mode || m.software_boost > 0 || m.gamma_applied)
        {
            let dim = if m.software_mode {
                let level = cfg.range_for(&m.id).clamp(m.brightness);
                m.brightness = level;
                Some(level)
            } else {
                None
            };
            let active_on_success = gamma_ramp_is_active(dim, m.software_boost);
            if self.stopping.load(Ordering::Acquire) {
                break;
            }
            let result = self.gamma.apply(&m.id, dim, m.software_boost);
            record_gamma_result(m, result, active_on_success);
        }

        self.publish_all();
    }

    fn set_software_mode(&mut self, id: &str, enabled: bool) {
        // Discard any stale queued brightness write from the previous backend
        if let Some((_, seq)) = self.pending_brightness.remove(id) {
            self.applied_brightness_seq.insert(id.to_string(), seq);
        }

        let (level, range) = self.config.update(|c| {
            c.software_dimming_monitors.insert(id.to_string(), enabled);
            let range = c.range_for(id);
            (c.software_brightness.get(id).copied().unwrap_or(100), range)
        });

        if let Some(idx) = self.monitors.iter().position(|m| m.id == id) {
            let boost = self.monitors[idx].software_boost;
            if enabled {
                let level = range.clamp(level);
                let m = &mut self.monitors[idx];
                m.software_mode = true;
                m.backend = BackendKind::SoftwareGamma;
                m.brightness = level;
                let result = self.gamma.apply(id, Some(level), boost);
                record_gamma_result(m, result, gamma_ramp_is_active(Some(level), boost));
                self.publish_all();
            } else {
                let result = self.gamma.apply(id, None, boost);
                let m = &mut self.monitors[idx];
                m.software_mode = false;
                m.backend = if m.wmi_instance.is_some() {
                    BackendKind::Wmi
                } else if m.brightness_range.is_some() {
                    BackendKind::DdcCi
                } else {
                    BackendKind::Unavailable
                };
                record_gamma_result(m, result, gamma_ramp_is_active(None, boost));
                self.need_refresh = true; // re-read real hardware brightness
            }
        } else {
            if !enabled {
                let _ = self.gamma.apply(id, None, 0);
            }
            self.need_refresh = true;
        }
    }

    fn set_software_boost(&mut self, id: &str, level: u32) {
        let clamped = level.min(gamma::MAX_BOOST_LEVEL);
        let Some(idx) = self.monitors.iter().position(|m| m.id == id) else {
            return;
        };

        let dim = if self.monitors[idx].software_mode {
            Some(self.monitors[idx].brightness)
        } else {
            None
        };

        let result = self.gamma.apply(id, dim, clamped);
        if result.is_ok() {
            self.monitors[idx].software_boost = clamped;
            self.config.update_in_memory(|c| {
                c.set_boost_for(id, clamped);
            });
            self.config_dirty_since = Some(Instant::now());
        }
        record_gamma_result(
            &mut self.monitors[idx],
            result,
            gamma_ramp_is_active(dim, clamped),
        );

        self.publish_all();
    }

    fn ddc_ready(&self, id: &str, now: Instant) -> bool {
        match self.last_ddc_write.get(id) {
            Some(prev) => now.duration_since(*prev) >= DDC_MIN_INTERVAL,
            None => true,
        }
    }

    fn flush_boost(&mut self) {
        for (id, level) in std::mem::take(&mut self.pending_boost) {
            self.set_software_boost(&id, level);
        }
    }

    fn wait_for_ddc(&self, id: &str) {
        if let Some(previous) = self.last_ddc_write.get(id) {
            thread::sleep(DDC_MIN_INTERVAL.saturating_sub(previous.elapsed()));
        }
    }

    fn flush_brightness(&mut self, force: bool) {
        let now = Instant::now();
        let ready: Vec<String> = self
            .pending_brightness
            .keys()
            .filter(|id| {
                let is_ddc = self
                    .monitors
                    .iter()
                    .any(|m| &m.id == *id && m.backend == BackendKind::DdcCi);
                force || !is_ddc || self.ddc_ready(id, now)
            })
            .cloned()
            .collect();

        for id in ready {
            let Some((percent, seq)) = self.pending_brightness.remove(&id) else {
                continue;
            };
            let Some(idx) = self.monitors.iter().position(|m| m.id == id) else {
                self.applied_brightness_seq.insert(id, seq);
                continue;
            };

            let result = match self.monitors[idx].backend {
                BackendKind::Wmi => {
                    let range = self.config.range_for(&id);
                    with_wmi_reconnect(
                        &mut self.wmi_client,
                        WmiBrightnessClient::connect,
                        |client| client.request_brightness(&id, percent, range),
                    )
                    .and_then(|write| {
                        let result = self.wmi_client
                            .as_ref()
                            .ok_or_else(|| "WMI bağlantısı yok".to_string())?
                            .complete_brightness(write);
                        result.map_err(|error| {
                            if let Some(actual) = error.observed {
                                self.monitors[idx].brightness = actual;
                            }
                            error.message
                        })
                    })
                }
                BackendKind::DdcCi => {
                    self.wait_for_ddc(&id);
                    self.last_ddc_write.insert(id.clone(), Instant::now());
                    self.monitors[idx]
                        .write_ddc_brightness(percent)
                        .map(|()| percent)
                }
                BackendKind::SoftwareGamma => {
                    let boost = self.monitors[idx].software_boost;
                    let res = self.gamma.apply(&id, Some(percent), boost);
                    if res.is_ok() {
                        self.monitors[idx].gamma_applied =
                            gamma_ramp_is_active(Some(percent), boost);
                        self.config.update_in_memory(|c| {
                            c.software_brightness.insert(id.clone(), percent);
                        });
                        self.config_dirty_since = Some(Instant::now());
                    }
                    res.map(|()| percent)
                }
                BackendKind::Unavailable => Err(
                    "Bu monitör için donanım kontrolü yok (Yazılım Karartma açabilirsiniz)"
                        .to_string(),
                ),
            };

            let m = &mut self.monitors[idx];
            match result {
                Ok(applied) => {
                    m.brightness = applied;
                    m.status_note = None;
                }
                Err(err) => m.status_note = Some(err),
            }
            self.applied_brightness_seq.insert(id, seq);
            self.publish_one(idx);
        }
    }

    fn flush_contrast(&mut self, force: bool) {
        let now = Instant::now();
        let ready: Vec<String> = self
            .pending_contrast
            .keys()
            .filter(|id| force || self.ddc_ready(id, now))
            .cloned()
            .collect();

        for id in ready {
            let Some((percent, seq)) = self.pending_contrast.remove(&id) else {
                continue;
            };
            let Some(idx) = self.monitors.iter().position(|m| m.id == id) else {
                self.applied_contrast_seq.insert(id, seq);
                continue;
            };

            let result = if self.monitors[idx].contrast.is_some() {
                self.wait_for_ddc(&id);
                self.last_ddc_write.insert(id.clone(), Instant::now());
                self.monitors[idx].write_ddc_contrast(percent)
            } else {
                Err("Bu monitörde kontrast denetimi kullanılamıyor".to_string())
            };

            let m = &mut self.monitors[idx];
            match result {
                Ok(()) => {
                    m.contrast = Some(percent);
                    m.status_note = None;
                }
                Err(err) => m.status_note = Some(err),
            }
            self.applied_contrast_seq.insert(id, seq);
            self.publish_one(idx);
        }
    }

    fn flush_debounced_config(&mut self, force: bool) {
        if force
            || self
                .config_dirty_since
                .is_some_and(|since| since.elapsed() >= CONFIG_SAVE_DEBOUNCE)
        {
            let previous_error = self.config.save_error();
            self.config.flush_save();
            // The store retains unsaved changes for the next write or explicit retry.
            self.config_dirty_since = None;
            if self.config.save_error() != previous_error {
                (self.on_update)();
            }
        }
    }

    /// On exit: flush any pending debounced config and restore normal gamma.
    fn cleanup(&mut self) {
        self.gamma.stop_and_restore();
        self.flush_debounced_config(true);
        // WmiBrightnessClient drop releases COM on this same thread
        self.wmi_client = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_deadline_does_not_wait_for_blocked_restoration() {
        let (_finished, waiting) = mpsc::channel();
        let (unblock, blocked) = mpsc::channel::<()>();
        let (timed_out, result) = mpsc::channel();
        let watchdog = thread::spawn(move || {
            watch_shutdown(
                waiting,
                Duration::ZERO,
                Duration::from_millis(20),
                move || {
                    let _ = blocked.recv();
                },
                move || timed_out.send(()).unwrap(),
            );
        });
        let deadline_fired = result.recv_timeout(Duration::from_secs(2));
        drop(unblock);
        watchdog.join().unwrap();
        assert!(deadline_fired.is_ok());
    }

    #[test]
    fn worker_completion_cannot_disarm_deadline_during_emergency_restore() {
        let (finished, waiting) = mpsc::channel();
        let (restore_started, started) = mpsc::channel();
        let (unblock, blocked) = mpsc::channel::<()>();
        let (timed_out, result) = mpsc::channel();
        let watchdog = thread::spawn(move || {
            watch_shutdown(
                waiting,
                Duration::ZERO,
                Duration::from_millis(100),
                move || {
                    let _ = restore_started.send(());
                    let _ = blocked.recv();
                },
                move || timed_out.send(()).unwrap(),
            );
        });
        started.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(finished);
        let deadline_fired = result.recv_timeout(Duration::from_secs(2));
        drop(unblock);
        watchdog.join().unwrap();
        assert!(deadline_fired.is_ok());
    }

    #[test]
    fn normal_shutdown_cancels_restore_attempt_and_deadline() {
        let (finished, waiting) = mpsc::channel::<()>();
        drop(finished);
        watch_shutdown(
            waiting,
            Duration::ZERO,
            Duration::ZERO,
            || panic!("normal shutdown needs no emergency restoration"),
            || panic!("normal shutdown must not time out"),
        );
    }

    fn sample_monitor(id: &str, brightness: u32, contrast: Option<u32>) -> MonitorState {
        MonitorState {
            id: id.to_string(),
            gdi_device_name: id.to_string(),
            target_verified: true,
            hmonitor_raw: 1,
            friendly_name: "Test".to_string(),
            connection_type: "HDMI".to_string(),
            is_internal: false,
            is_primary: true,
            backend: BackendKind::DdcCi,
            software_mode: false,
            software_boost: 0,
            gamma_applied: false,
            brightness,
            brightness_range: Some(ddcci::DdcRange::Vcp { max: 100 }),
            contrast,
            contrast_range: contrast.map(|_| ddcci::DdcRange::Vcp { max: 100 }),
            wmi_instance: None,
            status_note: None,
        }
    }

    fn test_worker(monitors: Vec<MonitorState>) -> (Arc<Mutex<SharedDisplayState>>, Worker) {
        let shared = Arc::new(Mutex::new(SharedDisplayState {
            monitors: monitors.clone(),
            scanning: false,
            ..Default::default()
        }));
        let worker = Worker {
            shared: Arc::clone(&shared),
            config: ConfigStore::new_ephemeral(AppConfig::default()),
            on_update: Box::new(|| {}),
            wmi_client: None,
            monitors,
            pending_brightness: HashMap::new(),
            pending_contrast: HashMap::new(),
            pending_boost: HashMap::new(),
            applied_brightness_seq: HashMap::new(),
            applied_contrast_seq: HashMap::new(),
            last_ddc_write: HashMap::new(),
            config_dirty_since: None,
            need_refresh: false,
            stopping: Arc::new(AtomicBool::new(false)),
            gamma: Arc::new(gamma::GammaEffects::default()),
        };
        (shared, worker)
    }

    #[test]
    fn publish_one_syncs_brightness_and_contrast_when_no_newer_pending_exists() {
        let (shared, mut worker) = test_worker(vec![sample_monitor("M1", 40, Some(50))]);
        // Simulate UI optimistic write (seq 1) followed by refresh overwrite or failed write reverting worker
        {
            let mut g = shared.lock().unwrap();
            g.brightness_seq.insert("M1".into(), 1);
            g.contrast_seq.insert("M1".into(), 1);
            g.monitors[0].brightness = 90;
            g.monitors[0].contrast = Some(85);
        }
        worker.applied_brightness_seq.insert("M1".into(), 1);
        worker.applied_contrast_seq.insert("M1".into(), 1);
        worker.monitors[0].brightness = 40;
        worker.monitors[0].contrast = Some(50);

        worker.publish_one(0);

        let g = shared.lock().unwrap();
        assert_eq!(g.monitors[0].brightness, 40);
        assert_eq!(g.monitors[0].contrast, Some(50));
    }

    #[test]
    fn publish_one_preserves_newer_optimistic_or_queued_slider_state() {
        let (shared, mut worker) = test_worker(vec![sample_monitor("M1", 30, Some(40))]);
        {
            let mut g = shared.lock().unwrap();
            g.brightness_seq.insert("M1".into(), 2);
            g.contrast_seq.insert("M1".into(), 2);
            g.monitors[0].brightness = 77;
            g.monitors[0].contrast = Some(66);
        }
        // Applied seq=1 while seq=2 is newer (and/or still queued)
        worker.applied_brightness_seq.insert("M1".into(), 1);
        worker.applied_contrast_seq.insert("M1".into(), 1);
        worker.pending_contrast.insert("M1".into(), (66, 2));

        worker.publish_one(0);

        let g = shared.lock().unwrap();
        assert_eq!(g.monitors[0].brightness, 77);
        assert_eq!(g.monitors[0].contrast, Some(66));
    }

    #[test]
    fn publish_all_updates_metadata_and_keeps_newer_slider_values() {
        let (shared, mut worker) = test_worker(vec![sample_monitor("M1", 30, Some(40))]);
        {
            let mut state = shared.lock().unwrap();
            state.brightness_seq.insert("M1".into(), 1);
            state.contrast_seq.insert("M1".into(), 1);
            state.monitors[0].brightness = 78;
            state.monitors[0].contrast = Some(65);
        }
        worker.monitors[0].friendly_name = "Refreshed".into();
        worker.publish_all();
        let state = shared.lock().unwrap();
        assert_eq!(state.monitors[0].brightness, 78);
        assert_eq!(state.monitors[0].contrast, Some(65));
        assert_eq!(state.monitors[0].friendly_name, "Refreshed");
    }

    #[test]
    fn shutdown_drains_final_brightness_and_contrast_commands() {
        let mut monitor = sample_monitor("M1", 30, None);
        monitor.backend = BackendKind::SoftwareGamma;
        let (shared, worker) = test_worker(vec![monitor]);
        let config = worker.config.clone();
        let (tx, rx) = mpsc::channel();
        for percent in [70, 100] {
            // The final value takes the no-effect path, with no owned ramp or live I/O.
            tx.send(WorkerCommand::SetBrightness {
                id: "M1".into(),
                percent,
                seq: percent as u64,
            })
            .unwrap();
        }
        tx.send(WorkerCommand::SetContrast {
            id: "M1".into(),
            percent: 40,
            seq: 1,
        })
        .unwrap();
        tx.send(WorkerCommand::Shutdown).unwrap();
        worker.run(rx);
        assert_eq!(config.snapshot().software_brightness.get("M1"), Some(&100));
        let state = shared.lock().unwrap();
        assert_eq!(state.monitors[0].brightness, 100);
        assert!(state.monitors[0]
            .status_note
            .as_deref()
            .unwrap()
            .contains("kontrast"));
    }

    #[test]
    fn boost_commands_coalesce_by_monitor_without_running_gamma() {
        let (_, mut worker) = test_worker(vec![sample_monitor("M1", 100, None)]);
        for level in [20, 50, 0] {
            worker.handle(WorkerCommand::SetSoftwareBoost {
                id: "M1".into(),
                level,
            });
        }
        assert_eq!(worker.pending_boost, HashMap::from([("M1".to_string(), 0)]));
    }

    #[test]
    fn set_software_mode_clears_stale_pending_brightness_only_for_target_monitor() {
        let (_shared, mut worker) = test_worker(vec![
            sample_monitor("M1", 50, None),
            sample_monitor("M2", 60, None),
        ]);
        worker.gamma.stop_and_restore();
        worker.pending_brightness.insert("M1".into(), (25, 1));
        worker.pending_brightness.insert("M2".into(), (75, 1));

        worker.set_software_mode("M1", true);

        assert!(!worker.pending_brightness.contains_key("M1"));
        assert_eq!(worker.pending_brightness.get("M2"), Some(&(75, 1)));
        assert!(worker.monitors[0].software_mode);
        assert_eq!(worker.monitors[0].backend, BackendKind::SoftwareGamma);
    }

    #[test]
    fn with_wmi_reconnect_handles_success_recovery_and_failures() {
        // 1. First-try success does not reconnect
        let mut client = Some(10u32);
        let mut connects = 0usize;
        let res = with_wmi_reconnect(
            &mut client,
            || {
                connects += 1;
                Ok(20u32)
            },
            |c| Ok(*c + 1),
        );
        assert_eq!(res, Ok(11));
        assert_eq!(connects, 0);
        assert_eq!(client, Some(10));

        // 2. Stale proxy fails -> drops proxy, reconnects, retries once, succeeds
        let mut client = Some(1u32);
        let mut connects = 0usize;
        let res = with_wmi_reconnect(
            &mut client,
            || {
                connects += 1;
                Ok(2u32)
            },
            |c| {
                if *c == 1 {
                    Err("stale".into())
                } else {
                    Ok(*c * 10)
                }
            },
        );
        assert_eq!(res, Ok(20));
        assert_eq!(connects, 1);
        assert_eq!(client, Some(2));

        // 3. Stale proxy fails and retry fails -> clears client to None
        let mut client = Some(1u32);
        let res: Result<(), String> =
            with_wmi_reconnect(&mut client, || Ok(2u32), |_| Err("still failing".into()));
        assert_eq!(res, Err("still failing".into()));
        assert_eq!(client, None);

        // 4. No initial client and connect fails -> returns "WMI bağlantısı yok"
        let mut client: Option<u32> = None;
        let res: Result<(), String> =
            with_wmi_reconnect(&mut client, || Err("no service".into()), |_| Ok(()));
        assert_eq!(res, Err("WMI bağlantısı yok".into()));
        assert_eq!(client, None);
    }

    #[test]
    fn publish_one_copies_gamma_tracking() {
        let mut m1 = sample_monitor("M1", 50, None);
        let (shared, mut worker) = test_worker(vec![m1.clone()]);
        m1.gamma_applied = true;
        worker.monitors[0] = m1;
        worker.publish_one(0);
        assert!(shared.lock().unwrap().monitors[0].gamma_applied);
    }

    #[test]
    fn initial_gamma_apply_failure_keeps_requested_boost_without_marking_ramp_active() {
        let mut monitor = sample_monitor("M1", 100, None);
        monitor.software_boost = 35;
        let active_on_success = gamma_ramp_is_active(None, monitor.software_boost);

        record_gamma_result(
            &mut monitor,
            Err("driver rejected ramp".to_string()),
            active_on_success,
        );

        assert_eq!(monitor.software_boost, 35);
        assert!(!monitor.gamma_applied);
        assert_eq!(monitor.status_note.as_deref(), Some("driver rejected ramp"));
    }

    #[test]
    fn failed_gamma_reapply_preserves_boost_and_shutdown_reset_tracking() {
        let mut monitor = sample_monitor("M1", 100, None);
        monitor.software_boost = 50;
        monitor.gamma_applied = true;
        let active_on_success = gamma_ramp_is_active(None, monitor.software_boost);

        record_gamma_result(
            &mut monitor,
            Err("driver rejected ramp".to_string()),
            active_on_success,
        );

        assert_eq!(monitor.software_boost, 50);
        assert!(monitor.gamma_applied);
        assert_eq!(monitor.status_note.as_deref(), Some("driver rejected ramp"));
    }

    #[test]
    fn gamma_reset_tracking_survives_monitor_refresh() {
        let mut previous_monitor = sample_monitor("M1", 100, None);
        previous_monitor.gamma_applied = true;
        let previous =
            HashMap::from([(previous_monitor.id.clone(), previous_monitor.gamma_applied)]);
        let mut reprobed_monitor = sample_monitor("M1", 100, None);
        reprobed_monitor.software_boost = 45;

        preserve_gamma_tracking(&previous, std::slice::from_mut(&mut reprobed_monitor));

        assert_eq!(reprobed_monitor.software_boost, 45);
        assert!(reprobed_monitor.gamma_applied);
    }

    #[test]
    fn flush_debounced_config_respects_debounce_and_force() {
        let (_shared, mut worker) = test_worker(vec![]);
        worker.config_dirty_since = Some(Instant::now());
        worker.flush_debounced_config(false);
        assert!(worker.config_dirty_since.is_some());

        worker.config_dirty_since = Some(Instant::now() - Duration::from_millis(500));
        worker.flush_debounced_config(false);
        assert!(worker.config_dirty_since.is_none());

        worker.config_dirty_since = Some(Instant::now());
        worker.flush_debounced_config(true);
        assert!(worker.config_dirty_since.is_none());
    }
}
