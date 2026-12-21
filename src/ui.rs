use crate::config::{self, AppConfig, ConfigStore};
use crate::display::{BackendKind, DisplayController, MonitorState};
use crate::tray::{AppTray, TrayAction};
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Frame, Key, Layout, Margin, RichText, Stroke, Vec2,
    ViewportCommand,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

// Windows 11 Fluent Dark palette (matches native Quick Settings / Twinkle Tray)
const FLYOUT_BG: Color32 = Color32::from_rgb(31, 31, 31);
const FLYOUT_BORDER: Color32 = Color32::from_rgb(62, 62, 66);
const FOOTER_BG: Color32 = Color32::from_rgb(24, 24, 24);
const SURFACE_HOVER: Color32 = Color32::from_rgb(48, 48, 52);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(245, 245, 245);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(158, 158, 166);
const ACCENT_WIN11: Color32 = Color32::from_rgb(96, 205, 255);
const ACCENT_ACTIVE_BG: Color32 = Color32::from_rgb(34, 62, 78);
const WARN_BG: Color32 = Color32::from_rgb(54, 42, 22);
const WARN_TEXT: Color32 = Color32::from_rgb(252, 211, 77);

pub const FLYOUT_WIDTH: f32 = 356.0;
const MARGIN_FROM_EDGE: f32 = 12.0;
const SHUTDOWN_WATCHDOG_MS: u64 = 4_000;

pub struct LumaApp {
    window_title: String,
    controller: DisplayController,
    tray: Option<AppTray>,
    config: ConfigStore,
    autostart: Arc<AtomicBool>,
    window_visible: Arc<AtomicBool>,
    quit_requested: Arc<AtomicBool>,
    show_requested: Arc<AtomicBool>,
    exiting: bool,
    initial_hide_pending: bool,
    show_settings: bool,
    shown_at: Instant,
    was_focused: bool,
    last_focus_hide: Arc<Mutex<Option<Instant>>>,
    last_applied_height: f32,
    positioned_once: bool,
    feedback_msg: Option<String>,
    pending_brightness: HashMap<String, u32>,
    pending_contrast: HashMap<String, u32>,
}

impl LumaApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        window_title: String,
        start_minimized: bool,
        show_listener: crate::single_instance::ShowListenerStarter,
    ) -> Self {
        apply_win11_theme(&cc.egui_ctx);

        let config = ConfigStore::new(AppConfig::load());
        let window_visible = Arc::new(AtomicBool::new(!start_minimized));
        let quit_requested = Arc::new(AtomicBool::new(false));
        let show_requested = Arc::new(AtomicBool::new(false));
        let last_focus_hide = Arc::new(Mutex::new(None));

        // Keep the autostart entry pointing at the exe that is actually running
        // (e.g. after install.bat moved it to %LOCALAPPDATA%).
        let autostart_initial = config::is_autostart_enabled();
        if autostart_initial {
            let _ = config::set_autostart_enabled(true);
        }
        let autostart = Arc::new(AtomicBool::new(autostart_initial));

        let ctx_repaint = cc.egui_ctx.clone();
        let vis_repaint = Arc::clone(&window_visible);
        let controller = DisplayController::start(config.clone(), move || {
            if vis_repaint.load(Ordering::SeqCst) {
                ctx_repaint.request_repaint();
            }
        });

        let tray = AppTray::create(
            window_title.clone(),
            cc.egui_ctx.clone(),
            Arc::clone(&window_visible),
            Arc::clone(&last_focus_hide),
            Arc::clone(&quit_requested),
            Arc::clone(&autostart),
            controller.refresh_trigger(),
        )
        .ok();

        // A second launch signals this event instead of starting a duplicate instance
        show_listener.spawn(
            window_title.clone(),
            cc.egui_ctx.clone(),
            Arc::clone(&show_requested),
        );

        Self {
            window_title,
            controller,
            tray,
            config,
            autostart,
            window_visible,
            quit_requested,
            show_requested,
            exiting: false,
            initial_hide_pending: start_minimized,
            show_settings: false,
            shown_at: Instant::now(),
            was_focused: false,
            last_focus_hide,
            last_applied_height: 0.0,
            positioned_once: false,
            feedback_msg: None,
            pending_brightness: HashMap::new(),
            pending_contrast: HashMap::new(),
        }
    }

    fn compute_flyout_height(&self, monitors: &[MonitorState]) -> f32 {
        let mut h = 16.0; // top padding
        if monitors.is_empty() {
            h += 62.0;
        } else {
            for m in monitors {
                h += 66.0; // compact Windows 11 monitor row (brightness)
                if m.contrast.is_some() {
                    h += 30.0; // compact contrast row (VCP 0x12)
                }
                if m.status_note.is_some() {
                    h += 34.0;
                }
            }
            if monitors.len() > 1 {
                h += (monitors.len() as f32 - 1.0) * 8.0;
            }
        }
        if self.show_settings {
            h += 76.0 + (monitors.len() as f32 * 56.0);
        }
        h += 46.0; // bottom footer bar
        h.clamp(124.0, 680.0)
    }

    fn anchor_above_tray(&mut self, ctx: &egui::Context, height: f32, force: bool) {
        if !force && self.positioned_once && (self.last_applied_height - height).abs() < 1.0 {
            return;
        }
        self.last_applied_height = height;
        self.positioned_once = true;

        let ppp = ctx.pixels_per_point().max(1.0);
        crate::tray::win32_apply_win11_corners(&self.window_title);
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(FLYOUT_WIDTH, height)));

        if let Some((x, y)) = tray_anchor_position(FLYOUT_WIDTH, height, ppp) {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(x, y)));
        }
    }

    fn show_flyout(&mut self, ctx: &egui::Context, monitors: &[MonitorState]) {
        self.window_visible.store(true, Ordering::SeqCst);
        self.shown_at = Instant::now();
        self.was_focused = false;
        // Reset transient state in case a previous HideWindow was coalesced while hidden
        self.show_settings = false;
        self.pending_brightness.clear();
        self.pending_contrast.clear();
        let height = self.compute_flyout_height(monitors);
        self.anchor_above_tray(ctx, height, true);
        crate::tray::win32_show_flyout(&self.window_title);
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        self.controller.refresh();
    }

    fn hide_flyout(&mut self, from_focus_loss: bool) {
        self.window_visible.store(false, Ordering::SeqCst);
        self.was_focused = false;
        self.show_settings = false;
        self.positioned_once = false;
        self.pending_brightness.clear();
        self.pending_contrast.clear();
        if from_focus_loss {
            if let Ok(mut guard) = self.last_focus_hide.lock() {
                *guard = Some(Instant::now());
            }
        }
        crate::tray::win32_hide_flyout(&self.window_title);
    }

    fn perform_clean_exit(&mut self, ctx: &egui::Context) {
        if self.exiting {
            return;
        }
        self.exiting = true;
        // 0. Hard deadline, armed BEFORE joining the worker: a display call stuck in the driver
        //    (DDC/CI, WMI) must never keep the process alive. Exceeds WMI_QUERY_TIMEOUT_MS so
        //    normal WMI timeout & cleanup finish before forced exit.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(SHUTDOWN_WATCHDOG_MS));
            std::process::exit(0);
        });
        // 1. Delete tray icon immediately on the main thread (zero ghost icon)
        self.tray = None;
        // 2. Stop & join worker thread + COM cleanup
        self.controller.shutdown();
        // 3. Request viewport & Win32 close
        ctx.send_viewport_cmd(ViewportCommand::Close);
        crate::tray::win32_close_flyout(&self.window_title);
        // 4. Cleanup is done: guarantee the process never hangs on GL/winit teardown
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(200));
            std::process::exit(0);
        });
    }

    fn apply_brightness(&self, monitors: &[MonitorState], target_id: &str, value: u32) {
        if self.config.sync_enabled() {
            for m in monitors {
                if m.backend != BackendKind::Unavailable {
                    let clamped = self.config.range_for(&m.id).clamp(value);
                    self.controller.set_brightness(&m.id, clamped);
                }
            }
        } else {
            let clamped = self.config.range_for(target_id).clamp(value);
            self.controller.set_brightness(target_id, clamped);
        }
    }

    fn apply_contrast(&self, target_id: &str, value: u32) {
        self.controller.set_contrast(target_id, value.min(100));
    }
}

impl eframe::App for LumaApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [31.0 / 255.0, 31.0 / 255.0, 31.0 / 255.0, 1.0]
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.tray = None;
        self.controller.shutdown();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.exiting {
            return;
        }

        if self.quit_requested.load(Ordering::SeqCst)
            || ctx.input(|i| i.viewport().close_requested())
        {
            self.perform_clean_exit(ctx);
            return;
        }

        let state = self.controller.snapshot();

        if self.initial_hide_pending {
            self.initial_hide_pending = false;
            self.hide_flyout(false);
            return;
        }

        // Second launch of the exe -> just open the existing flyout
        if self.show_requested.swap(false, Ordering::SeqCst) {
            self.show_flyout(ctx, &state.monitors);
        }

        // Process tray clicks & right-click menu actions
        let actions = self
            .tray
            .as_ref()
            .map(|t| t.drain_actions())
            .unwrap_or_default();

        for action in actions {
            match action {
                TrayAction::ShowWindow => {
                    self.show_flyout(ctx, &state.monitors);
                }
                TrayAction::HideWindow => {
                    self.hide_flyout(false);
                }
                TrayAction::ToggleAutostart => {
                    let current = self.autostart.load(Ordering::SeqCst);
                    let enabled = self
                        .tray
                        .as_ref()
                        .map(|t| t.is_autostart_checked())
                        .unwrap_or(!current);
                    match config::set_autostart_enabled(enabled) {
                        Ok(()) => {
                            self.autostart.store(enabled, Ordering::SeqCst);
                            self.feedback_msg = None;
                        }
                        Err(e) => {
                            if let Some(tray) = &self.tray {
                                tray.set_autostart_checked(current);
                            }
                            self.feedback_msg = Some(e);
                        }
                    }
                }
                TrayAction::Quit => {
                    self.perform_clean_exit(ctx);
                    return;
                }
            }
        }

        // (A second launch is handled via `show_requested`, so a hidden window never re-opens itself
        // just because a stale focus flag is still set right after hiding.)
        if !self.window_visible.load(Ordering::SeqCst) {
            return;
        }
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(false);

        // Auto-dismiss when clicking outside the flyout or pressing Escape (native Windows 11 behavior)
        if focused {
            self.was_focused = true;
        }
        let esc_pressed = ctx.input(|i| i.key_pressed(Key::Escape));
        if esc_pressed {
            self.hide_flyout(false);
            return;
        }
        if !focused && self.was_focused && self.shown_at.elapsed() > Duration::from_millis(220) {
            self.hide_flyout(true);
            return;
        }

        // Keep flyout sized tightly and anchored right above the system tray
        let desired_height = self.compute_flyout_height(&state.monitors);
        self.anchor_above_tray(ctx, desired_height, false);

        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(FLYOUT_BG)
                    .stroke(Stroke::new(1.0_f32, FLYOUT_BORDER))
                    .corner_radius(CornerRadius::ZERO)
                    .inner_margin(Margin::same(0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.set_height(ui.available_height());

                        // Main monitor controls area
                        Frame::new()
                            .inner_margin(Margin {
                                left: 16,
                                right: 16,
                                top: 14,
                                bottom: 10,
                            })
                            .show(ui, |ui| {
                                if state.monitors.is_empty() {
                                    ui.add_space(12.0);
                                    ui.centered_and_justified(|ui| {
                                        let msg = if state.scanning {
                                            "Ekranlar algılanıyor..."
                                        } else {
                                            "Aktif ekran bulunamadı."
                                        };
                                        ui.label(
                                            RichText::new(msg).color(TEXT_SECONDARY).size(13.0),
                                        );
                                    });
                                    ui.add_space(12.0);
                                } else {
                                    for (idx, monitor) in state.monitors.iter().enumerate() {
                                        self.render_monitor_row(ui, monitor, &state.monitors);
                                        if idx + 1 < state.monitors.len() {
                                            ui.add_space(8.0);
                                        }
                                    }
                                }

                                // Expandable inline settings drawer
                                if self.show_settings {
                                    ui.add_space(6.0);
                                    ui.separator();
                                    ui.add_space(6.0);

                                    let mut auto = self.autostart.load(Ordering::SeqCst);
                                    if ui
                                        .checkbox(
                                            &mut auto,
                                            RichText::new("Windows ile otomatik başlat")
                                                .size(12.0)
                                                .color(TEXT_PRIMARY),
                                        )
                                        .changed()
                                    {
                                        match config::set_autostart_enabled(auto) {
                                            Ok(()) => {
                                                self.autostart.store(auto, Ordering::SeqCst);
                                                if let Some(tray) = &self.tray {
                                                    tray.set_autostart_checked(auto);
                                                }
                                                self.feedback_msg = None;
                                            }
                                            Err(e) => self.feedback_msg = Some(e),
                                        }
                                    }

                                    let mut on_release = self.config.apply_on_release();
                                    if ui
                                        .checkbox(
                                            &mut on_release,
                                            RichText::new("Sürüklemeyi bırakınca uygula")
                                                .size(12.0)
                                                .color(TEXT_PRIMARY),
                                        )
                                        .on_hover_text(
                                            "Açıkken parlaklık ve kontrast yalnızca kaydırıcıyı bıraktığınızda monitöre gönderilir",
                                        )
                                        .changed()
                                    {
                                        self.config.update(|c| c.apply_on_release = on_release);
                                        if !on_release {
                                            self.pending_brightness.clear();
                                            self.pending_contrast.clear();
                                        }
                                    }

                                    for m in &state.monitors {
                                        ui.add_space(4.0);
                                        let range = self.config.range_for(&m.id);
                                        let mut min_v = range.min;
                                        let mut max_v = range.max;
                                        let mut limit_changed = false;

                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(&m.friendly_name)
                                                    .size(11.5)
                                                    .strong()
                                                    .color(TEXT_PRIMARY),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if range.is_custom()
                                                        && ui
                                                            .add(
                                                                egui::Button::new(
                                                                    RichText::new("↺")
                                                                        .size(11.0)
                                                                        .color(TEXT_SECONDARY),
                                                                )
                                                                .fill(Color32::TRANSPARENT)
                                                                .corner_radius(CornerRadius::same(4)),
                                                            )
                                                            .on_hover_text("Sınırı 0–100% olarak sıfırla")
                                                            .clicked()
                                                    {
                                                        min_v = 0;
                                                        max_v = 100;
                                                        limit_changed = true;
                                                    }

                                                    if ui
                                                        .add(
                                                            egui::DragValue::new(&mut max_v)
                                                                .range((min_v + 1).min(100)..=100)
                                                                .suffix("%")
                                                                .speed(0.5),
                                                        )
                                                        .changed()
                                                    {
                                                        limit_changed = true;
                                                    }
                                                    ui.label(
                                                        RichText::new("–")
                                                            .size(11.0)
                                                            .color(TEXT_SECONDARY),
                                                    );
                                                    if ui
                                                        .add(
                                                            egui::DragValue::new(&mut min_v)
                                                                .range(0..=max_v.saturating_sub(1))
                                                                .suffix("%")
                                                                .speed(0.5),
                                                        )
                                                        .changed()
                                                    {
                                                        limit_changed = true;
                                                    }
                                                    ui.label(
                                                        RichText::new("Sınır:")
                                                            .size(11.0)
                                                            .color(TEXT_SECONDARY),
                                                    );
                                                },
                                            );
                                        });

                                        if limit_changed {
                                            let saved = self
                                                .config
                                                .update(|c| c.set_range_for(&m.id, min_v, max_v));
                                            if m.backend != BackendKind::Unavailable {
                                                let clamped = saved.clamp(m.brightness);
                                                if clamped != m.brightness {
                                                    self.controller.set_brightness(&m.id, clamped);
                                                }
                                            }
                                        }

                                        let mut sw = m.software_mode;
                                        if ui
                                            .checkbox(
                                                &mut sw,
                                                RichText::new("Yazılım karartma (ELMB vb.)")
                                                    .size(11.0)
                                                    .color(TEXT_SECONDARY),
                                            )
                                            .changed()
                                        {
                                            self.controller.set_software_mode(&m.id, sw);
                                        }
                                    }

                                    if let Some(msg) = &self.feedback_msg {
                                        ui.label(
                                            RichText::new(msg).size(11.0).color(WARN_TEXT),
                                        );
                                    }
                                }
                            });

                        // Bottom Windows 11-style compact action bar
                        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                            Frame::new()
                                .fill(FOOTER_BG)
                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(44, 44, 48)))
                                .corner_radius(CornerRadius::ZERO)
                                .inner_margin(Margin::symmetric(12, 8))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        // Sync toggle pill
                                        let sync_on = self.config.sync_enabled();
                                        let sync_btn = egui::Button::new(
                                            RichText::new(if sync_on {
                                                "🔗 Senkronize"
                                            } else {
                                                "🔗 Bağımsız"
                                            })
                                            .size(11.5)
                                            .color(if sync_on {
                                                ACCENT_WIN11
                                            } else {
                                                TEXT_SECONDARY
                                            }),
                                        )
                                        .fill(if sync_on {
                                            ACCENT_ACTIVE_BG
                                        } else {
                                            Color32::TRANSPARENT
                                        })
                                        .stroke(Stroke::new(
                                            1.0_f32,
                                            if sync_on {
                                                ACCENT_WIN11.gamma_multiply(0.45)
                                            } else {
                                                Color32::TRANSPARENT
                                            },
                                        ))
                                        .corner_radius(CornerRadius::same(5));

                                        if ui
                                            .add(sync_btn)
                                            .on_hover_text("Tüm ekranların parlaklığını birlikte ayarla")
                                            .clicked()
                                        {
                                            self.config
                                                .update(|c| c.sync_enabled = !c.sync_enabled);
                                        }

                                        // Right-aligned utility icons
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                // Exit icon button
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new("⏻")
                                                                .size(13.0)
                                                                .color(TEXT_SECONDARY),
                                                        )
                                                        .fill(Color32::TRANSPARENT)
                                                        .corner_radius(CornerRadius::same(5)),
                                                    )
                                                    .on_hover_text("LumaControl'den Çık")
                                                    .clicked()
                                                {
                                                    self.perform_clean_exit(ctx);
                                                }

                                                // Settings gear toggle
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new("⚙")
                                                                .size(13.5)
                                                                .color(if self.show_settings {
                                                                    ACCENT_WIN11
                                                                } else {
                                                                    TEXT_SECONDARY
                                                                }),
                                                        )
                                                        .fill(if self.show_settings {
                                                            SURFACE_HOVER
                                                        } else {
                                                            Color32::TRANSPARENT
                                                        })
                                                        .corner_radius(CornerRadius::same(5)),
                                                    )
                                                    .on_hover_text("Ayarlar")
                                                    .clicked()
                                                {
                                                    self.show_settings = !self.show_settings;
                                                }

                                                // Refresh button
                                                if ui
                                                    .add_enabled(
                                                        !state.scanning,
                                                        egui::Button::new(
                                                            RichText::new("↻")
                                                                .size(14.0)
                                                                .color(TEXT_SECONDARY),
                                                        )
                                                        .fill(Color32::TRANSPARENT)
                                                        .corner_radius(CornerRadius::same(5)),
                                                    )
                                                    .on_hover_text("Ekranları Yeniden Tara")
                                                    .clicked()
                                                {
                                                    self.controller.refresh();
                                                }
                                            },
                                        );
                                    });
                                });
                        });
                    });
            });
    }
}

impl LumaApp {
    fn render_monitor_row(
        &mut self,
        ui: &mut egui::Ui,
        monitor: &MonitorState,
        all_monitors: &[MonitorState],
    ) {
        let controllable = monitor.backend != BackendKind::Unavailable;
        let range = self.config.range_for(&monitor.id);
        let apply_on_release = self.config.apply_on_release();

        let initial_val = self
            .pending_brightness
            .get(&monitor.id)
            .copied()
            .unwrap_or(monitor.brightness);
        let mut val = range.clamp(initial_val);
        let is_pending_b = self.pending_brightness.contains_key(&monitor.id);

        ui.vertical(|ui| {
            // Top label row: Icon + Monitor Name + subtle mode tag + optional limit badge + large percentage
            ui.horizontal(|ui| {
                let icon = if monitor.is_internal { "💻" } else { "🖥" };
                ui.label(
                    RichText::new(format!("{icon}  {}", monitor.friendly_name))
                        .font(FontId::proportional(13.5))
                        .strong()
                        .color(TEXT_PRIMARY),
                );

                let tag = match monitor.backend {
                    BackendKind::Wmi => "WMI",
                    BackendKind::DdcCi => "DDC/CI",
                    BackendKind::SoftwareGamma => "Yazılım",
                    BackendKind::Unavailable => "Kapalı",
                };
                ui.label(RichText::new(tag).size(10.5).color(TEXT_SECONDARY));

                if range.is_custom() {
                    ui.label(
                        RichText::new(format!("[{}–{}%]", range.min, range.max))
                            .size(10.0)
                            .color(ACCENT_WIN11),
                    );
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(if controllable {
                            format!("{val}")
                        } else {
                            "—".to_string()
                        })
                        .font(FontId::proportional(17.0))
                        .strong()
                        .color(if !controllable {
                            TEXT_SECONDARY
                        } else if is_pending_b {
                            ACCENT_WIN11
                        } else {
                            TEXT_PRIMARY
                        }),
                    );
                });
            });

            ui.add_space(4.0);

            // Clean full-width Windows 11-style brightness slider respecting custom [min..=max]
            ui.horizontal(|ui| {
                ui.label(RichText::new("☀").size(14.0).color(TEXT_SECONDARY))
                    .on_hover_text("Parlaklık");
                ui.add_space(4.0);
                ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(160.0);

                let slider = egui::Slider::new(&mut val, range.min..=range.max)
                    .show_value(false)
                    .trailing_fill(true);

                let resp = ui.add_enabled(controllable, slider);
                if apply_on_release {
                    if resp.changed() {
                        if resp.dragged() {
                            self.pending_brightness.insert(monitor.id.clone(), val);
                        } else {
                            // Single click on slider track or keyboard step -> apply immediately
                            self.pending_brightness.remove(&monitor.id);
                            self.apply_brightness(all_monitors, &monitor.id, val);
                        }
                    }
                    if resp.drag_stopped() {
                        let final_val = self.pending_brightness.remove(&monitor.id).unwrap_or(val);
                        self.apply_brightness(all_monitors, &monitor.id, final_val);
                    }
                } else if resp.changed() {
                    self.pending_brightness.remove(&monitor.id);
                    self.apply_brightness(all_monitors, &monitor.id, val);
                }
            });

            // Optional DDC/CI Contrast (VCP 0x12) slim slider row for supported external monitors
            if let Some(hw_contrast) = monitor.contrast {
                ui.add_space(4.0);
                let mut c_val = self
                    .pending_contrast
                    .get(&monitor.id)
                    .copied()
                    .unwrap_or(hw_contrast)
                    .min(100);
                let is_pending_c = self.pending_contrast.contains_key(&monitor.id);

                ui.horizontal(|ui| {
                    ui.label(RichText::new("◐").size(13.5).color(TEXT_SECONDARY))
                        .on_hover_text("Kontrast (DDC/CI VCP 0x12)");
                    ui.add_space(4.0);
                    ui.spacing_mut().slider_width = (ui.available_width() - 34.0).max(130.0);

                    let c_slider = egui::Slider::new(&mut c_val, 0..=100)
                        .show_value(false)
                        .trailing_fill(true);

                    let c_resp = ui.add(c_slider);
                    if apply_on_release {
                        if c_resp.changed() {
                            if c_resp.dragged() {
                                self.pending_contrast.insert(monitor.id.clone(), c_val);
                            } else {
                                self.pending_contrast.remove(&monitor.id);
                                self.apply_contrast(&monitor.id, c_val);
                            }
                        }
                        if c_resp.drag_stopped() {
                            let final_c =
                                self.pending_contrast.remove(&monitor.id).unwrap_or(c_val);
                            self.apply_contrast(&monitor.id, final_c);
                        }
                    } else if c_resp.changed() {
                        self.pending_contrast.remove(&monitor.id);
                        self.apply_contrast(&monitor.id, c_val);
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(format!("{c_val}")).size(12.5).strong().color(
                            if is_pending_c {
                                ACCENT_WIN11
                            } else {
                                TEXT_SECONDARY
                            },
                        ));
                    });
                });
            }

            // Only show warning banner if there is an actual error/lock (e.g. ELMB on)
            if let Some(note) = &monitor.status_note {
                ui.add_space(4.0);
                Frame::new()
                    .fill(WARN_BG)
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("⚠ {note}"))
                                .size(10.5)
                                .color(WARN_TEXT),
                        );
                    });
            }
        });
    }
}

/// Calculates the bottom-right logical (x, y) position directly above the Windows taskbar.
fn tray_anchor_position(width: f32, height: f32, pixels_per_point: f32) -> Option<(f32, f32)> {
    unsafe {
        let mut work = RECT::default();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut RECT as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            let right_logical = work.right as f32 / pixels_per_point;
            let bottom_logical = work.bottom as f32 / pixels_per_point;
            let x = (right_logical - width - MARGIN_FROM_EDGE).max(8.0);
            let y = (bottom_logical - height - MARGIN_FROM_EDGE).max(8.0);
            return Some((x, y));
        }
    }
    None
}

fn apply_win11_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = FLYOUT_BG;
    visuals.window_fill = FLYOUT_BG;
    visuals.selection.bg_fill = ACCENT_WIN11;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_WIN11);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(78, 78, 84);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.5_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(96, 96, 102);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, ACCENT_WIN11);
    visuals.widgets.active.bg_fill = ACCENT_WIN11;
    visuals.widgets.active.fg_stroke = Stroke::new(2.0_f32, Color32::WHITE);
    visuals.slider_trailing_fill = true;

    let mut style = (*ctx.style()).clone();
    style.spacing.slider_rail_height = 5.0;
    style.spacing.interact_size.y = 22.0;
    // Disable multi-frame hover/slider animations so no delayed repaint timer can fire after SW_HIDE
    style.animation_time = 0.0;
    ctx.set_style(style);
    ctx.set_visuals(visuals);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_watchdog_exceeds_wmi_timeout() {
        assert!(SHUTDOWN_WATCHDOG_MS > crate::display::wmi::WMI_QUERY_TIMEOUT_MS as u64);
    }
}
