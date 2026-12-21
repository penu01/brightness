pub mod ddcci;
pub mod edid;
pub mod gamma;
pub mod wmi;

use crate::config::{AppConfig, ConfigStore};
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use wmi::WmiBrightnessClient;

const DDC_MIN_INTERVAL: Duration = Duration::from_millis(45);
const CONFIG_SAVE_DEBOUNCE: Duration = Duration::from_millis(400);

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
    pub hmonitor_raw: isize,
    pub friendly_name: String,
    pub connection_type: String,
    pub is_internal: bool,
    pub is_primary: bool,
    pub backend: BackendKind,
    pub software_mode: bool,
    pub brightness: u32,
    pub max_vcp: Option<u32>,
    pub contrast: Option<u32>,
    pub max_contrast_vcp: Option<u32>,
    pub status_note: Option<String>,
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
    Shutdown,
}

pub struct DisplayController {
    shared: Arc<Mutex<SharedDisplayState>>,
    tx: Sender<WorkerCommand>,
    worker_handle: Option<thread::JoinHandle<()>>,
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
        let worker_handle = thread::Builder::new()
            .name("display-worker".to_string())
            .spawn(move || {
                Worker::new(shared_worker, config, Box::new(on_update)).run(rx);
            })
            .expect("Display worker thread başlatılamadı");

        // Kick off initial scan immediately
        let _ = tx.send(WorkerCommand::Refresh);

        Self {
            shared,
            tx,
            worker_handle: Some(worker_handle),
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

    pub fn software_dimmed_ids(&self) -> Vec<String> {
        self.shared
            .lock()
            .map(|g| {
                g.monitors
                    .iter()
                    .filter(|m| m.software_mode)
                    .map(|m| m.id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Stops the worker and waits for it (resets software gamma & releases COM). Idempotent.
    pub fn shutdown(&mut self) {
        // Restore normal gamma immediately even if the worker is stalled in WMI/DDC
        for id in self.software_dimmed_ids() {
            let _ = gamma::reset_gamma(&id);
        }
        let _ = self.tx.send(WorkerCommand::Shutdown);
        if let Some(handle) = self.worker_handle.take() {
            let _ = handle.join();
        }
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
    let displays = edid::enumerate_displays();
    let mut results = Vec::with_capacity(displays.len());

    for d in displays {
        let force_software = config
            .software_dimming_monitors
            .get(&d.gdi_device_name)
            .copied()
            .unwrap_or(false);
        let saved_sw = config.software_brightness.get(&d.gdi_device_name).copied();

        let mut hw_backend = BackendKind::Unavailable;
        let mut hw_brightness: Option<u32> = None;
        let mut max_vcp = None;
        let mut contrast = None;
        let mut note: Option<String> = None;

        // Internal laptop panel -> WMI first
        if d.is_internal {
            match wmi_client.map(|c| c.get_brightness()) {
                Some(Ok(level)) => {
                    hw_backend = BackendKind::Wmi;
                    hw_brightness = Some(level);
                }
                Some(Err(e)) => note = Some(e),
                None => note = Some("WMI servisine bağlanılamadı".to_string()),
            }
        }

        // External monitors (or internal panels without WMI) -> DDC/CI (VCP 0x10 + 0x12)
        if hw_backend == BackendKind::Unavailable {
            match ddcci::read_brightness(d.hmonitor_raw) {
                Ok(ddc) => {
                    hw_backend = BackendKind::DdcCi;
                    hw_brightness = Some(ddc.percent);
                    max_vcp = Some(ddc.max_value);
                    contrast = ddcci::read_contrast(d.hmonitor_raw).ok();
                    note = None;
                }
                Err(e) => {
                    if note.is_none() {
                        note = Some(e);
                    }
                }
            }
        }

        let (backend, brightness, status_note) = if force_software {
            (BackendKind::SoftwareGamma, saved_sw.unwrap_or(100), None)
        } else if hw_backend == BackendKind::Unavailable {
            (BackendKind::Unavailable, saved_sw.unwrap_or(100), note)
        } else {
            (hw_backend, hw_brightness.unwrap_or(100), None)
        };

        results.push(MonitorState {
            id: d.gdi_device_name,
            hmonitor_raw: d.hmonitor_raw,
            friendly_name: d.friendly_name,
            connection_type: d.connection_type,
            is_internal: d.is_internal,
            is_primary: d.is_primary,
            backend,
            software_mode: force_software,
            brightness: brightness.min(100),
            max_vcp,
            contrast: contrast.map(|c| c.percent),
            max_contrast_vcp: contrast.map(|c| c.max_value),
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
    applied_brightness_seq: HashMap<String, u64>,
    applied_contrast_seq: HashMap<String, u64>,
    last_ddc_write: HashMap<String, Instant>,
    config_dirty_since: Option<Instant>,
    need_refresh: bool,
    shutdown: bool,
}

impl Worker {
    fn new(
        shared: Arc<Mutex<SharedDisplayState>>,
        config: ConfigStore,
        on_update: Box<dyn Fn() + Send>,
    ) -> Self {
        Self {
            shared,
            config,
            on_update,
            wmi_client: WmiBrightnessClient::connect().ok(),
            monitors: Vec::new(),
            pending_brightness: HashMap::new(),
            pending_contrast: HashMap::new(),
            applied_brightness_seq: HashMap::new(),
            applied_contrast_seq: HashMap::new(),
            last_ddc_write: HashMap::new(),
            config_dirty_since: None,
            need_refresh: false,
            shutdown: false,
        }
    }

    fn has_pending(&self) -> bool {
        !self.pending_brightness.is_empty()
            || !self.pending_contrast.is_empty()
            || self.config_dirty_since.is_some()
    }

    fn run(mut self, rx: Receiver<WorkerCommand>) {
        loop {
            // Block if idle; otherwise poll briefly so throttled writes get flushed
            let cmd_opt = if self.has_pending() {
                rx.recv_timeout(Duration::from_millis(15)).ok()
            } else {
                match rx.recv() {
                    Ok(cmd) => Some(cmd),
                    Err(_) => break, // UI side dropped the channel
                }
            };

            if let Some(first) = cmd_opt {
                self.handle(first);
                // Coalesce rapid slider moves: only the last queued value per monitor survives
                while let Ok(next) = rx.try_recv() {
                    self.handle(next);
                }
            }

            if self.shutdown {
                break;
            }

            if self.need_refresh {
                self.need_refresh = false;
                self.refresh();
            }

            self.flush_brightness();
            self.flush_contrast();
            self.flush_debounced_config(false);
        }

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
            WorkerCommand::Shutdown => self.shutdown = true,
        }
    }

    fn publish_all(&self) {
        if let Ok(mut g) = self.shared.lock() {
            g.monitors = self.monitors.clone();
            g.scanning = false;
        }
        (self.on_update)();
    }

    fn publish_one(&self, idx: usize) {
        let m = &self.monitors[idx];
        let applied_b = self.applied_brightness_seq.get(&m.id).copied().unwrap_or(0);
        let applied_c = self.applied_contrast_seq.get(&m.id).copied().unwrap_or(0);
        let has_pending_b = self.pending_brightness.contains_key(&m.id);
        let has_pending_c = self.pending_contrast.contains_key(&m.id);

        if let Ok(mut g) = self.shared.lock() {
            let latest_b = g.brightness_seq.get(&m.id).copied().unwrap_or(0);
            let latest_c = g.contrast_seq.get(&m.id).copied().unwrap_or(0);
            if let Some(s) = g.monitors.iter_mut().find(|s| s.id == m.id) {
                if !has_pending_b && latest_b <= applied_b {
                    s.brightness = m.brightness;
                }
                if !has_pending_c && latest_c <= applied_c {
                    s.contrast = m.contrast;
                }
                s.status_note = m.status_note.clone();
                s.hmonitor_raw = m.hmonitor_raw;
            }
        }
        (self.on_update)();
    }

    fn refresh(&mut self) {
        if self.wmi_client.is_none() {
            self.wmi_client = WmiBrightnessClient::connect().ok();
        }
        let cfg = self.config.snapshot();
        self.monitors = probe_all_monitors(self.wmi_client.as_ref(), &cfg);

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
            }
        }

        // Re-apply software dimming (gamma ramps are lost on reboot, display change or sleep)
        for m in self.monitors.iter_mut().filter(|m| m.software_mode) {
            let level = cfg.range_for(&m.id).clamp(m.brightness);
            m.brightness = level;
            m.status_note = gamma::set_software_brightness(&m.id, level).err();
        }

        self.publish_all();
    }

    fn set_software_mode(&mut self, id: &str, enabled: bool) {
        // Discard any stale queued brightness write from the previous backend
        self.pending_brightness.remove(id);

        let (level, range) = self.config.update(|c| {
            c.software_dimming_monitors.insert(id.to_string(), enabled);
            let range = c.range_for(id);
            (c.software_brightness.get(id).copied().unwrap_or(100), range)
        });

        if let Some(idx) = self.monitors.iter().position(|m| m.id == id) {
            if enabled {
                let level = range.clamp(level);
                let m = &mut self.monitors[idx];
                m.software_mode = true;
                m.backend = BackendKind::SoftwareGamma;
                m.brightness = level;
                m.status_note = gamma::set_software_brightness(id, level).err();
                self.publish_all();
            } else {
                let _ = gamma::reset_gamma(id);
                self.need_refresh = true; // re-read real hardware brightness
            }
        } else {
            if !enabled {
                let _ = gamma::reset_gamma(id);
            }
            self.need_refresh = true;
        }
    }

    fn ddc_ready(&self, id: &str, now: Instant) -> bool {
        match self.last_ddc_write.get(id) {
            Some(prev) => now.duration_since(*prev) >= DDC_MIN_INTERVAL,
            None => true,
        }
    }

    /// Re-resolves a stale HMONITOR (after sleep/wake/resolution change). Returns the new handle.
    fn refresh_handle(&mut self, idx: usize) -> Option<isize> {
        let id = self.monitors[idx].id.clone();
        let found = edid::enumerate_displays()
            .into_iter()
            .find(|d| d.gdi_device_name == id)?;
        self.monitors[idx].hmonitor_raw = found.hmonitor_raw;
        Some(found.hmonitor_raw)
    }

    fn flush_brightness(&mut self) {
        let now = Instant::now();
        let ready: Vec<String> = self
            .pending_brightness
            .keys()
            .filter(|id| {
                let is_ddc = self
                    .monitors
                    .iter()
                    .any(|m| &m.id == *id && m.backend == BackendKind::DdcCi);
                !is_ddc || self.ddc_ready(id, now)
            })
            .cloned()
            .collect();

        for id in ready {
            let Some((percent, seq)) = self.pending_brightness.remove(&id) else {
                continue;
            };
            let Some(idx) = self.monitors.iter().position(|m| m.id == id) else {
                continue;
            };

            let result = match self.monitors[idx].backend {
                BackendKind::Wmi => {
                    with_wmi_reconnect(&mut self.wmi_client, WmiBrightnessClient::connect, |c| {
                        c.set_brightness(percent)
                    })
                }
                BackendKind::DdcCi => {
                    self.last_ddc_write.insert(id.clone(), Instant::now());
                    let max_vcp = self.monitors[idx].max_vcp;
                    let hmon = self.monitors[idx].hmonitor_raw;
                    ddcci::write_brightness(hmon, percent, max_vcp).or_else(|_| {
                        match self.refresh_handle(idx) {
                            Some(h) => ddcci::write_brightness(h, percent, max_vcp),
                            None => Err("Monitör bağlantısı koptu — Yenile'ye basın".to_string()),
                        }
                    })
                }
                BackendKind::SoftwareGamma => {
                    let res = gamma::set_software_brightness(&id, percent);
                    if res.is_ok() {
                        self.config.update_in_memory(|c| {
                            c.software_brightness.insert(id.clone(), percent);
                        });
                        self.config_dirty_since = Some(Instant::now());
                    }
                    res
                }
                BackendKind::Unavailable => Err(
                    "Bu monitör için donanım kontrolü yok (Yazılım Karartma açabilirsiniz)"
                        .to_string(),
                ),
            };

            let m = &mut self.monitors[idx];
            match result {
                Ok(()) => {
                    m.brightness = percent;
                    m.status_note = None;
                }
                Err(err) => m.status_note = Some(err),
            }
            self.applied_brightness_seq.insert(id, seq);
            self.publish_one(idx);
        }
    }

    fn flush_contrast(&mut self) {
        let now = Instant::now();
        let ready: Vec<String> = self
            .pending_contrast
            .keys()
            .filter(|id| self.ddc_ready(id, now))
            .cloned()
            .collect();

        for id in ready {
            let Some((percent, seq)) = self.pending_contrast.remove(&id) else {
                continue;
            };
            let Some(idx) = self.monitors.iter().position(|m| m.id == id) else {
                continue;
            };

            self.last_ddc_write.insert(id.clone(), Instant::now());
            let max_c = self.monitors[idx].max_contrast_vcp;
            let hmon = self.monitors[idx].hmonitor_raw;
            let result = ddcci::write_contrast(hmon, percent, max_c).or_else(|_| {
                match self.refresh_handle(idx) {
                    Some(h) => ddcci::write_contrast(h, percent, max_c),
                    None => Err("Monitör bağlantısı koptu — Yenile'ye basın".to_string()),
                }
            });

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
        if let Some(since) = self.config_dirty_since {
            if force || since.elapsed() >= CONFIG_SAVE_DEBOUNCE {
                self.config_dirty_since = None;
                self.config.flush_save();
            }
        }
    }

    /// On exit: flush any pending debounced config and restore normal gamma.
    fn cleanup(&mut self) {
        self.flush_debounced_config(true);
        for m in self.monitors.iter().filter(|m| m.software_mode) {
            let _ = gamma::reset_gamma(&m.id);
        }
        // WmiBrightnessClient drop releases COM on this same thread
        self.wmi_client = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_monitor(id: &str, brightness: u32, contrast: Option<u32>) -> MonitorState {
        MonitorState {
            id: id.to_string(),
            hmonitor_raw: 1,
            friendly_name: "Test".to_string(),
            connection_type: "HDMI".to_string(),
            is_internal: false,
            is_primary: true,
            backend: BackendKind::DdcCi,
            software_mode: false,
            brightness,
            max_vcp: Some(100),
            contrast,
            max_contrast_vcp: contrast.map(|_| 100),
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
            applied_brightness_seq: HashMap::new(),
            applied_contrast_seq: HashMap::new(),
            last_ddc_write: HashMap::new(),
            config_dirty_since: None,
            need_refresh: false,
            shutdown: false,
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
    fn set_software_mode_clears_stale_pending_brightness_only_for_target_monitor() {
        let (_shared, mut worker) = test_worker(vec![
            sample_monitor("M1", 50, None),
            sample_monitor("M2", 60, None),
        ]);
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
    fn software_dimmed_ids_returns_only_software_mode_monitors() {
        let mut m1 = sample_monitor("M1", 50, None);
        m1.software_mode = true;
        let m2 = sample_monitor("M2", 60, None);
        let (shared, _worker) = test_worker(vec![m1, m2]);
        let (tx, _rx) = mpsc::channel();
        let ctrl = DisplayController {
            shared,
            tx,
            worker_handle: None,
        };
        assert_eq!(ctrl.software_dimmed_ids(), vec!["M1".to_string()]);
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
