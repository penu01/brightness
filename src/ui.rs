mod appearance;

use self::appearance::Appearance;
#[cfg(test)]
use crate::config::AppConfig;
use crate::config::{self, BrightnessRange, ConfigStore};
use crate::display::{BackendKind, DisplayController, MonitorState, SharedDisplayState};
use crate::renderer::RenderBackend;
use crate::tray::{AppTray, TrayAction};
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Frame, Key, Layout, Margin, RichText, Stroke, Vec2,
    ViewportCommand,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::WindowsAndMessaging::{IDRETRY, MB_ICONERROR, MB_RETRYCANCEL};

pub const FLYOUT_WIDTH: f32 = 356.0;
const MARGIN_FROM_EDGE: f32 = 12.0;
const FOOTER_HEIGHT: f32 = 46.0;
const ICON_BUTTON_SIZE: Vec2 = Vec2::new(24.0, 22.0);
const LIMIT_FIELD_WIDTH: f32 = 34.0;
const LIMIT_FIELD_MARGIN: Margin = Margin::symmetric(4, 2);
const TRAY_RESTORE_WARNING: &str = "Sistem tepsisi simgesi yeniden eklenemedi";

fn slider_commit_value(
    response: &egui::Response,
    apply_on_release: bool,
    pending: &mut HashMap<String, u32>,
    monitor_id: &str,
    value: u32,
) -> Option<u32> {
    if apply_on_release && response.drag_stopped() {
        let last_drag_value = pending.remove(monitor_id);
        return Some(if response.changed() {
            value
        } else {
            last_drag_value.unwrap_or(value)
        });
    }
    if !response.changed() {
        return None;
    }
    if apply_on_release && response.dragged() {
        pending.insert(monitor_id.to_owned(), value);
        return None;
    }
    pending.remove(monitor_id);
    Some(value)
}

#[derive(Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum LimitKind {
    Brightness,
    Contrast,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum LimitBound {
    Min,
    Max,
}

impl LimitKind {
    fn field(self, monitor: &str, bound: LimitBound) -> egui::Id {
        egui::Id::new(("monitor-limit", monitor, self, bound))
    }

    fn range(self, config: &ConfigStore, monitor: &str) -> BrightnessRange {
        match self {
            Self::Brightness => config.range_for(monitor),
            Self::Contrast => config.contrast_range_for(monitor),
        }
    }
}

impl LimitBound {
    fn value(self, range: BrightnessRange) -> u32 {
        match self {
            Self::Min => range.min,
            Self::Max => range.max,
        }
    }
}

#[derive(Clone)]
struct LimitIdentity {
    monitor: String,
    kind: LimitKind,
    bound: LimitBound,
}

#[derive(Clone, Copy)]
struct LimitTarget<'a> {
    id: &'a str,
    verified: bool,
    brightness: Option<u32>,
    contrast: Option<u32>,
}

#[derive(Default)]
struct LimitDrafts(HashMap<egui::Id, String>, HashMap<egui::Id, LimitIdentity>);

impl LimitDrafts {
    fn cancel_on_escape(&mut self, ctx: &egui::Context) -> bool {
        if !ctx.input(|input| input.key_pressed(Key::Escape)) {
            return false;
        }
        let editing = self.0.keys().any(|&field| {
            ctx.memory(|memory| memory.has_focus(field) || memory.had_focus_last_frame(field))
        });
        self.0.clear();
        self.1.clear();
        editing
    }

    fn text(&self, field: egui::Id, committed: u32) -> String {
        self.0
            .get(&field)
            .cloned()
            .unwrap_or_else(|| committed.to_string())
    }

    fn change(&mut self, field: egui::Id, text: String) {
        self.0.insert(field, text);
    }

    fn identify(&mut self, field: egui::Id, monitor: &str, kind: LimitKind, bound: LimitBound) {
        self.1.insert(field, LimitIdentity { monitor: monitor.into(), kind, bound });
    }

    fn cancel(&mut self, field: egui::Id) {
        self.0.remove(&field);
        self.1.remove(&field);
    }

    fn commit(
        &mut self,
        field: egui::Id,
        bound: LimitBound,
        range: BrightnessRange,
    ) -> Option<BrightnessRange> {
        self.1.remove(&field);
        let value = self
            .0
            .remove(&field)?
            .trim()
            .parse::<i64>()
            .ok()?
            .clamp(0, 100) as u32;
        // Keep the opposite, already committed bound fixed.
        let limit = match bound {
            LimitBound::Min => BrightnessRange {
                min: value.min(range.max - 1),
                ..range
            },
            LimitBound::Max => BrightnessRange {
                max: value.max(range.min + 1),
                ..range
            },
        };
        (limit != range).then_some(limit)
    }
}

fn limit_text_input(
    drafts: &mut LimitDrafts,
    ui: &mut egui::Ui,
    monitor: &str,
    monitor_name: &str,
    kind: LimitKind,
    bound: LimitBound,
    range: BrightnessRange,
) -> Option<BrightnessRange> {
    let field = kind.field(monitor, bound);
    let mut text = drafts.text(field, bound.value(range));
    let response = ui.add(
        egui::TextEdit::singleline(&mut text)
            .id(field)
            .desired_width(LIMIT_FIELD_WIDTH)
            .margin(LIMIT_FIELD_MARGIN)
            .horizontal_align(Align::Center),
    ).on_hover_text(match bound {
        LimitBound::Min => "Alt sınır (%)",
        LimitBound::Max => "Üst sınır (%)",
    });
    let metric = match kind {
        LimitKind::Brightness => "Parlaklık",
        LimitKind::Contrast => "Kontrast",
    };
    let limit = match bound {
        LimitBound::Min => "alt sınırı",
        LimitBound::Max => "üst sınırı",
    };
    let label = format!("{metric} {limit} (%) — {monitor_name}");
    set_accessible_label(&response, &label);
    focus_outline(ui, &response);
    if response.has_focus() || response.changed() {
        drafts.identify(field, monitor, kind, bound);
    }
    if response.changed() {
        drafts.change(field, text);
    }
    if response.lost_focus() {
        ui.ctx().request_repaint();
        return drafts.commit(field, bound, range);
    }
    None
}

fn flush_limit_drafts(
    config: &ConfigStore,
    drafts: &mut LimitDrafts,
    targets: &[LimitTarget<'_>],
    mut apply: impl FnMut(&str, LimitKind, u32),
) {
    for target in targets.iter().filter(|target| target.verified) {
        for kind in [LimitKind::Brightness, LimitKind::Contrast] {
            for bound in [LimitBound::Min, LimitBound::Max] {
                let field = kind.field(target.id, bound);
                let range = kind.range(config, target.id);
                if let Some(limit) = drafts.commit(field, bound, range) {
                    let current = match kind {
                        LimitKind::Brightness => target.brightness,
                        LimitKind::Contrast => target.contrast,
                    };
                    commit_monitor_limit(config, kind, target.id, limit, current, |value| {
                        apply(target.id, kind, value);
                    });
                }
            }
        }
    }

    // A refresh can remove a monitor between editing and exit. Its limits are
    // still a valid per-device preference, but it is no longer a live target.
    let mut absent: Vec<_> = drafts.1.iter().map(|(&field, identity)| (field, identity.clone())).collect();
    absent.sort_by(|a, b| a.1.monitor.cmp(&b.1.monitor)
        .then(a.1.kind.cmp(&b.1.kind))
        .then(a.1.bound.cmp(&b.1.bound)));
    for (field, identity) in absent {
        let range = identity.kind.range(config, &identity.monitor);
        if let Some(limit) = drafts.commit(field, identity.bound, range) {
            commit_monitor_limit(config, identity.kind, &identity.monitor, limit, None, |_| {});
        }
    }
    drafts.0.clear();
    drafts.1.clear();
}

fn limit_frame_start(ctx: &egui::Context, drafts: &mut LimitDrafts, quit_requested: bool) -> (bool, bool) {
    let cancelled = drafts.cancel_on_escape(ctx);
    let exit = quit_requested || ctx.input(|input| input.viewport().close_requested());
    (cancelled, exit)
}

fn commit_monitor_limit(
    config: &ConfigStore,
    kind: LimitKind,
    monitor: &str,
    limit: BrightnessRange,
    current: Option<u32>,
    apply: impl FnOnce(u32),
) {
    if limit == kind.range(config, monitor) {
        return;
    }
    let updated = config.update(|config| match kind {
        LimitKind::Brightness => config.set_range_for(monitor, limit.min, limit.max),
        LimitKind::Contrast => config.set_contrast_range_for(monitor, limit.min, limit.max),
    });
    if let Some(current) = current {
        let clamped = updated.clamp(current);
        if clamped != current {
            apply(clamped);
        }
    }
}

// Test controllers never start a display worker.
enum UiController {
    Live(DisplayController),
    #[cfg(test)]
    Test { writes: std::cell::RefCell<Vec<(String, LimitKind, u32)>> },
}
impl UiController {
    fn snapshot(&self) -> SharedDisplayState { match self {
        Self::Live(c) => c.snapshot(),
        #[cfg(test)] Self::Test { .. } => SharedDisplayState::default(),
    }}
    fn refresh(&self) { match self {
        Self::Live(c) => c.refresh(),
        #[cfg(test)] Self::Test { .. } => (),
    }}
    fn shutdown(&mut self) { match self {
        Self::Live(c) => c.shutdown(),
        #[cfg(test)] Self::Test { .. } => (),
    }}
    fn set_brightness(&self, id: &str, value: u32) { match self {
        Self::Live(c) => c.set_brightness(id, value),
        #[cfg(test)] Self::Test { writes } => writes.borrow_mut().push((id.into(), LimitKind::Brightness, value)),
    }}
    fn set_contrast(&self, id: &str, value: u32) { match self {
        Self::Live(c) => c.set_contrast(id, value),
        #[cfg(test)] Self::Test { writes } => writes.borrow_mut().push((id.into(), LimitKind::Contrast, value)),
    }}
    fn set_software_mode(&self, id: &str, value: bool) { match self {
        Self::Live(c) => c.set_software_mode(id, value),
        #[cfg(test)] Self::Test { .. } => (),
    }}
    fn set_software_boost(&self, id: &str, value: u32) { match self {
        Self::Live(c) => c.set_software_boost(id, value),
        #[cfg(test)] Self::Test { .. } => (),
    }}
    fn is_live(&self) -> bool { match self {
        Self::Live(_) => true,
        #[cfg(test)] Self::Test { .. } => false,
    }}
}

pub struct DimKitApp {
    window_title: String,
    appearance: Appearance,
    controller: UiController,
    tray: Option<AppTray>,
    config: ConfigStore,
    active_renderer: RenderBackend,
    autostart: Arc<AtomicBool>,
    window_visible: Arc<AtomicBool>,
    quit_requested: Arc<AtomicBool>,
    tray_registered: bool,
    show_requested: Arc<AtomicBool>,
    exiting: bool,
    initial_hide_pending: bool,
    show_settings: bool,
    startup_warning: bool,
    shown_at: Instant,
    was_focused: bool,
    last_focus_hide: crate::tray::SharedFocusHide,
    last_geometry: Option<(egui::Pos2, Vec2)>,
    anchor_fallback: (i32, i32),
    feedback_msg: Option<String>,
    pending_brightness: HashMap<String, u32>,
    pending_contrast: HashMap<String, u32>,
    pending_boost: HashMap<String, u32>,
    limit_drafts: LimitDrafts,
    #[cfg(test)]
    test_actions: Vec<TrayAction>,
    #[cfg(test)]
    test_present: bool,
    #[cfg(test)]
    test_verified: bool,
}

impl DimKitApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        window_title: String,
        start_minimized: bool,
        show_listener: crate::single_instance::ShowListenerStarter,
        config: ConfigStore,
        active_renderer: RenderBackend,
    ) -> Self {
        appearance::load_system_font(&cc.egui_ctx);
        let appearance = Appearance::system(&cc.egui_ctx);
        appearance.apply(&cc.egui_ctx);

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

        let tray_result = AppTray::create(
            window_title.clone(),
            cc.egui_ctx.clone(),
            Arc::clone(&window_visible),
            Arc::clone(&last_focus_hide),
            Arc::clone(&quit_requested),
            Arc::clone(&autostart),
            controller.refresh_trigger(),
        );
        let mut startup_warnings = Vec::new();
        let tray = match tray_result {
            Ok(tray) => Some(tray),
            Err(error) => {
                startup_warnings.push(error);
                None
            }
        };
        if tray.is_none() {
            window_visible.store(true, Ordering::SeqCst);
            crate::tray::win32_show_flyout(&window_title);
            cc.egui_ctx
                .send_viewport_cmd(ViewportCommand::Visible(true));
        }

        // A second launch signals this event instead of starting a duplicate instance
        if let Err(error) = show_listener.spawn(
            crate::tray::find_flyout_hwnd(&window_title),
            cc.egui_ctx.clone(),
            Arc::clone(&show_requested),
        ) {
            startup_warnings.push(format!(
                "İkinci başlatmadan pencereyi açma özelliği kullanılamıyor: {error}"
            ));
        }
        let startup_warning = (!startup_warnings.is_empty())
            .then(|| format!("Başlangıç uyarısı: {}", startup_warnings.join("; ")));
        let tray_registered = tray.is_some();
        let initial_hide_pending = start_minimized && tray_registered;
        let has_startup_warning = startup_warning.is_some();

        Self {
            window_title,
            appearance,
            controller: UiController::Live(controller),
            tray,
            config,
            active_renderer,
            autostart,
            window_visible,
            quit_requested,
            tray_registered,
            show_requested,
            exiting: false,
            initial_hide_pending,
            show_settings: has_startup_warning,
            startup_warning: has_startup_warning,
            shown_at: Instant::now(),
            was_focused: false,
            last_focus_hide,
            last_geometry: None,
            anchor_fallback: (0, 0),
            feedback_msg: startup_warning,
            pending_brightness: HashMap::new(),
            pending_contrast: HashMap::new(),
            pending_boost: HashMap::new(),
            limit_drafts: LimitDrafts::default(),
            #[cfg(test)]
            test_actions: Vec::new(),
            #[cfg(test)]
            test_present: false,
            #[cfg(test)]
            test_verified: false,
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
            let contrast_rows = monitors.iter().filter(|m| m.contrast.is_some()).count() as f32;
            let feedback_rows = if self.feedback_msg.is_some() {
                24.0
            } else {
                0.0
            };
            let settings_rows = monitors.iter().filter(|m| m.target_verified).count() as f32;
            h += 124.0 + (settings_rows * 106.0) + (contrast_rows * 24.0) + feedback_rows;
        }
        if self.config.save_error().is_some() {
            h += 30.0;
        }
        (h + FOOTER_HEIGHT).max(124.0)
    }

    fn render_graphics_settings(&self, ui: &mut egui::Ui) {
        let saved = self.config.render_backend();
        let mut selected = saved;
        ui.horizontal(|ui| {
            ui.label("Grafik altyapısı");
            let combo = egui::ComboBox::from_id_salt("render_backend")
                .selected_text(selected.map_or("Otomatik", RenderBackend::name))
                .width(112.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut selected, None, "Otomatik");
                    for backend in RenderBackend::FALLBACK_ORDER {
                        ui.selectable_value(&mut selected, Some(backend), backend.name());
                    }
                });
            focus_outline(ui, &combo.response);
        });
        if selected != saved {
            self.config.update(|config| config.render_backend = selected);
        }
        ui.small(format!(
            "Etkin: {} · Seçim sonraki açılışta uygulanır.",
            self.active_renderer.name()
        ));
    }

    fn anchor_above_tray(&mut self, ctx: &egui::Context, height: f32, force: bool) {
        if force || self.last_geometry.is_none() {
            self.anchor_fallback = crate::tray::cursor_position().unwrap_or((0, 0));
        }
        let tray = self.tray.as_ref().and_then(AppTray::icon_rect);
        if let Some((position, size)) =
            tray_geometry(tray, self.anchor_fallback, height, ctx.pixels_per_point())
        {
            if !force && self.last_geometry == Some((position, size)) {
                return;
            }
            self.last_geometry = Some((position, size));
            crate::tray::win32_apply_win11_corners(&self.window_title);
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(position));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
        }
    }

    fn show_flyout(&mut self, ctx: &egui::Context, monitors: &[MonitorState]) {
        self.commit_limit_drafts(monitors);
        self.window_visible.store(true, Ordering::SeqCst);
        self.shown_at = Instant::now();
        self.was_focused = false;
        // Reset transient state in case a previous HideWindow was coalesced while hidden
        self.show_settings = self.startup_warning;
        self.pending_brightness.clear();
        self.pending_contrast.clear();
        self.pending_boost.clear();
        let height = self.compute_flyout_height(monitors);
        self.anchor_above_tray(ctx, height, true);
        crate::tray::win32_show_flyout(&self.window_title);
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        self.controller.refresh();
    }

    fn hide_flyout(&mut self, from_focus_loss: bool) {
        self.commit_limit_drafts(&self.controller.snapshot().monitors);
        self.window_visible.store(false, Ordering::SeqCst);
        self.was_focused = false;
        self.show_settings = false;
        self.last_geometry = None;
        self.pending_brightness.clear();
        self.pending_contrast.clear();
        self.pending_boost.clear();
        self.limit_drafts.0.clear();
        self.limit_drafts.1.clear();
        if from_focus_loss {
            if let Ok(mut guard) = self.last_focus_hide.lock() {
                *guard = Some(crate::tray::FocusHideMarker {
                    hidden_at: Instant::now(),
                    cursor: crate::tray::cursor_position(),
                });
            }
        }
        if self.controller.is_live() { crate::tray::win32_hide_flyout(&self.window_title); }
    }

    fn perform_clean_exit(&mut self, ctx: &egui::Context) {
        if self.exiting {
            return;
        }
        self.exiting = true;
        self.commit_limit_drafts(&self.controller.snapshot().monitors);
        self.tray = None;
        self.controller.shutdown();
        ctx.send_viewport_cmd(ViewportCommand::Close);
        if self.controller.is_live() {
            crate::tray::win32_close_flyout(&self.window_title);
        }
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
        let clamped = self.config.contrast_range_for(target_id).clamp(value);
        self.controller.set_contrast(target_id, clamped);
    }

    fn apply_monitor_limit(&self, monitor: &MonitorState, kind: LimitKind, limit: BrightnessRange) {
        let current = match kind {
            LimitKind::Brightness => {
                (monitor.backend != BackendKind::Unavailable).then_some(monitor.brightness)
            }
            LimitKind::Contrast => monitor.contrast,
        };
        commit_monitor_limit(
            &self.config,
            kind,
            &monitor.id,
            limit,
            current,
            |value| match kind {
                LimitKind::Brightness => self.controller.set_brightness(&monitor.id, value),
                LimitKind::Contrast => self.controller.set_contrast(&monitor.id, value),
            },
        );
    }

    fn commit_limit_drafts(&mut self, monitors: &[MonitorState]) {
        #[cfg(test)]
        if !self.controller.is_live() {
            let target = LimitTarget { id: "panel", verified: self.test_verified, brightness: Some(90), contrast: None };
            let targets = if self.test_present { std::slice::from_ref(&target) } else { &[] };
            flush_limit_drafts(&self.config, &mut self.limit_drafts, targets, |id, kind, value| match kind {
                LimitKind::Brightness => self.controller.set_brightness(id, value),
                LimitKind::Contrast => self.controller.set_contrast(id, value),
            });
            return;
        }
        if self.limit_drafts.0.is_empty() {
            return;
        }
        let targets: Vec<_> = monitors.iter().map(|monitor| LimitTarget {
            id: &monitor.id,
            verified: monitor.target_verified,
            brightness: (monitor.backend != BackendKind::Unavailable).then_some(monitor.brightness),
            contrast: monitor.contrast,
        }).collect();
        flush_limit_drafts(&self.config, &mut self.limit_drafts, &targets, |id, kind, value| {
            match kind {
                LimitKind::Brightness => self.controller.set_brightness(id, value),
                LimitKind::Contrast => self.controller.set_contrast(id, value),
            }
        });
    }

    fn render_limit_field(
        &mut self,
        ui: &mut egui::Ui,
        monitor: &MonitorState,
        kind: LimitKind,
        bound: LimitBound,
    ) -> Option<BrightnessRange> {
        let range = kind.range(&self.config, &monitor.id);
        limit_text_input(
            &mut self.limit_drafts, ui, &monitor.id, &monitor.friendly_name, kind, bound, range,
        )
    }

    fn render_limit_controls(
        &mut self,
        ui: &mut egui::Ui,
        monitor: &MonitorState,
        kind: LimitKind,
    ) {
        let range = kind.range(&self.config, &monitor.id);
        let colors = self.appearance.palette;
        let label = match kind {
            LimitKind::Brightness if monitor.contrast.is_some() => "Parlaklık:",
            LimitKind::Brightness => "Sınır:",
            LimitKind::Contrast => "Kontrast:",
        };
        let measure = |text: &str| {
            ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(11.0), colors.secondary)
        };
        let label = measure(label);
        let dash = measure("–");
        let spacing = ui.spacing().item_spacing.x;
        let mut width = label.size().x + dash.size().x
            + 2.0 * (LIMIT_FIELD_WIDTH + LIMIT_FIELD_MARGIN.sum().x) + 3.0 * spacing;
        if range.is_custom() {
            width += ICON_BUTTON_SIZE.x + spacing;
        }
        let reset_hint = match kind {
            LimitKind::Brightness => "Parlaklık sınırını 0–100% olarak sıfırla",
            LimitKind::Contrast => "Kontrast sınırını 0–100% olarak sıfırla",
        };
        right_aligned_row(ui, width, |ui| {
            ui.label(label);
            let min = self.render_limit_field(ui, monitor, kind, LimitBound::Min);
            ui.label(dash);
            let max = self.render_limit_field(ui, monitor, kind, LimitBound::Max);
            if range.is_custom()
                && simple_icon_button(
                    ui, SimpleIcon::Reset, colors.secondary,
                    &format!("{reset_hint} — {}", monitor.friendly_name), None,
                ).clicked()
            {
                for bound in [LimitBound::Min, LimitBound::Max] {
                    self.limit_drafts.cancel(kind.field(&monitor.id, bound));
                }
                self.apply_monitor_limit(monitor, kind, BrightnessRange::default());
            } else {
                for limit in [max, min].into_iter().flatten() {
                    self.apply_monitor_limit(monitor, kind, limit);
                }
            }
        });
    }
}

impl eframe::App for DimKitApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.appearance.palette.panel.to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.commit_limit_drafts(&self.controller.snapshot().monitors);
        self.tray = None;
        self.controller.shutdown();
        while let Some(error) = self.config.save_error() {
            let message = format!(
                "{error}\n\nKaydedilmemiş ayarları yeniden kaydetmeyi deneyin. İptal ederseniz DimKit bu değişiklikleri kaydetmeden kapanır."
            );
            if crate::show_message_box(&message, MB_RETRYCANCEL | MB_ICONERROR) != IDRETRY {
                break;
            }
            self.config.flush_save();
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_ui(ctx);
    }
}

impl DimKitApp {
    fn update_ui(&mut self, ctx: &egui::Context) {
        if self.exiting {
            return;
        }

        if self.controller.is_live() {
            let appearance = Appearance::system(ctx);
            if self.appearance != appearance {
                appearance.apply(ctx);
                self.appearance = appearance;
            }
        }

        // Escape wins over every path that can flush drafts, including native
        // focus loss, activation requests, and exit in the same frame.
        let (cancelled_limit, exit_requested) = limit_frame_start(
            ctx,
            &mut self.limit_drafts,
            self.quit_requested.load(Ordering::SeqCst),
        );
        let state = self.controller.snapshot();
        let show_requested = self.show_requested.swap(false, Ordering::SeqCst);
        let actions = self.tray.as_ref().map(|t| t.drain_actions()).unwrap_or_default();
        #[cfg(test)]
        let mut actions = actions;
        #[cfg(test)]
        actions.append(&mut self.test_actions);
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(false);
        let lifecycle = exit_requested || show_requested || (!focused && self.was_focused)
            || actions.iter().any(|action| matches!(action,
                TrayAction::ShowWindow | TrayAction::HideWindow | TrayAction::Quit
                | TrayAction::RegistrationChanged(false)));
        // Give the focused editor this frame's input before any lifecycle path
        // flushes drafts. Escape still cancels before rendering or flushing.
        let pre_rendered = lifecycle && self.window_visible.load(Ordering::SeqCst)
            && self.show_settings && !ctx.input(|i| i.key_pressed(Key::Escape));
        if pre_rendered {
            self.render_content(ctx, &state);
            if self.exiting { return; }
        }
        if exit_requested {
            self.perform_clean_exit(ctx);
            return;
        }

        if self.initial_hide_pending {
            self.initial_hide_pending = false;
            if !show_requested && !self.window_visible.load(Ordering::SeqCst) {
                self.hide_flyout(false);
            }
        }

        // Second launch of the exe -> just open the existing flyout
        if show_requested {
            self.show_flyout(ctx, &state.monitors);
        }

        // Process tray clicks & right-click menu actions
        for action in actions {
            match action {
                TrayAction::RegistrationChanged(registered) => {
                    self.tray_registered = registered;
                    if !registered {
                        self.show_flyout(ctx, &state.monitors);
                        self.show_settings = true;
                        self.feedback_msg = Some(TRAY_RESTORE_WARNING.into());
                    } else if self.feedback_msg.as_deref() == Some(TRAY_RESTORE_WARNING) {
                        self.feedback_msg = None;
                    }
                }
                TrayAction::ShowWindow => {
                    self.show_flyout(ctx, &state.monitors);
                }
                TrayAction::HideWindow => {
                    self.commit_limit_drafts(&state.monitors);
                    self.hide_flyout(false);
                }
                TrayAction::AutostartResult(result) => {
                    self.feedback_msg = result.err();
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
        if !focused && self.was_focused {
            self.commit_limit_drafts(&state.monitors);
        }

        // Auto-dismiss when clicking outside the flyout or pressing Escape (native Windows 11 behavior)
        if focused {
            self.was_focused = true;
        }
        let esc_pressed = ctx.input(|i| i.key_pressed(Key::Escape));
        if esc_pressed && !cancelled_limit {
            if self.tray_registered {
                self.hide_flyout(false);
            } else {
                self.perform_clean_exit(ctx);
            }
            return;
        }
        if self.tray_registered
            && !focused
            && self.was_focused
            && self.shown_at.elapsed() > Duration::from_millis(220)
        {
            self.commit_limit_drafts(&state.monitors);
            self.hide_flyout(true);
            return;
        }

        // Keep flyout sized tightly and anchored right above the system tray
        let desired_height = self.compute_flyout_height(&state.monitors);
        if self.controller.is_live() { self.anchor_above_tray(ctx, desired_height, false); }

        if !pre_rendered {
            self.render_content(ctx, &state);
        }
    }
}

impl DimKitApp {
    // A monitor can disappear or become unverified in the same frame as an
    // exit. Keep processing the already focused editor, but only as a draft;
    // flushing an orphaned target saves its preference without a display write.
    fn capture_orphaned_limit_input(&mut self, ui: &mut egui::Ui, monitors: &[MonitorState]) {
        let ctx = ui.ctx().clone();
        let focused = self.limit_drafts.1.iter().find_map(|(&field, identity)| {
            let rendered = monitors.iter().any(|monitor| monitor.id == identity.monitor
                && monitor.target_verified
                && (identity.kind == LimitKind::Brightness || monitor.contrast.is_some()));
            #[cfg(test)]
            let rendered = if !self.controller.is_live() { self.test_present && self.test_verified } else { rendered };
            (!rendered && ctx.memory(|memory| memory.has_focus(field)))
                .then(|| (field, identity.clone()))
        });
        if let Some((field, identity)) = focused {
            let range = identity.kind.range(&self.config, &identity.monitor);
            let mut text = self.limit_drafts.text(field, identity.bound.value(range));
            ui.scope(|ui| {
                    ui.set_opacity(0.0);
                    if ui.add(egui::TextEdit::singleline(&mut text).id(field)).changed() {
                        self.limit_drafts.change(field, text);
                    }
                });
        }
    }

    fn render_content(&mut self, ctx: &egui::Context, state: &SharedDisplayState) {
        #[cfg(test)]
        if !self.controller.is_live() {
            if !self.test_present || !self.test_verified {
                egui::CentralPanel::default().show(ctx, |ui| self.capture_orphaned_limit_input(ui, &state.monitors));
                return;
            }
            let range = self.config.range_for("panel");
            let mut limit = None;
            egui::CentralPanel::default().show(ctx, |ui| {
                limit = limit_text_input(&mut self.limit_drafts, ui,
                    "panel", "panel",
                    LimitKind::Brightness, LimitBound::Max, range);
            });
            if let Some(limit) = limit {
                let current = (self.test_present && self.test_verified).then_some(90);
                commit_monitor_limit(&self.config, LimitKind::Brightness, "panel", limit, current,
                    |value| self.controller.set_brightness("panel", value));
            }
            return;
        }
        let colors = self.appearance.palette;
        let save_error = self.config.save_error();
        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(colors.panel)
                    .stroke(Stroke::new(1.0_f32, colors.border))
                    .corner_radius(CornerRadius::ZERO)
                    .inner_margin(Margin::same(0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.set_height(ui.available_height());

                        if let Some(error) = &save_error {
                            ui.horizontal(|ui| {
                                ui.add_space(12.0);
                                ui.label(RichText::new("Ayarlar kaydedilemedi").color(colors.warning))
                                    .on_hover_text(error);
                                let retry = ui.button("Yeniden dene");
                                focus_outline(ui, &retry);
                                if retry.clicked() {
                                    self.config.flush_save();
                                }
                            });
                        }

                        // Keep the action bar visible while the monitor controls scroll.
                        let body_height = (ui.available_height() - FOOTER_HEIGHT).max(1.0);
                        egui::ScrollArea::vertical().max_height(body_height).show(ui, |ui| {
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
                                                RichText::new(msg).color(colors.secondary).size(13.0),
                                            );
                                        });
                                        ui.add_space(12.0);
                                    } else {
                                        for (idx, monitor) in state.monitors.iter().enumerate() {
                                            ui.push_id(("display", &monitor.id), |ui| {
                                                self.render_monitor_row(ui, monitor, &state.monitors);
                                            });
                                            if idx + 1 < state.monitors.len() {
                                                ui.add_space(8.0);
                                            }
                                        }
                                    }

                                    // Expandable inline settings drawer
                                    if self.show_settings {
                                        self.capture_orphaned_limit_input(ui, &state.monitors);
                                        ui.add_space(6.0);
                                        ui.separator();
                                        ui.add_space(6.0);

                                        let mut auto = self.autostart.load(Ordering::SeqCst);
                                        let autostart = flyout_checkbox(ui,
                                                &mut auto,
                                                RichText::new("Windows ile otomatik başlat")
                                                    .size(12.0)
                                                    .color(colors.text),
                                        );
                                        focus_outline(ui, &autostart);
                                        if autostart.changed() {
                                            self.feedback_msg = config::change_autostart(&self.autostart, auto, |checked| {
                                                if let Some(tray) = &self.tray {
                                                    tray.set_autostart_checked(checked);
                                                }
                                            }).err();
                                        }

                                        let mut on_release = self.config.apply_on_release();
                                        let apply_on_release = flyout_checkbox(ui,
                                                &mut on_release,
                                                RichText::new("Sürüklemeyi bırakınca uygula")
                                                    .size(12.0)
                                                    .color(colors.text),
                                            )
                                            .on_hover_text(
                                                "Açıkken parlaklık ve kontrast yalnızca kaydırıcıyı bıraktığınızda monitöre gönderilir",
                                            );
                                        focus_outline(ui, &apply_on_release);
                                        if apply_on_release.changed() {
                                            self.config.update(|c| c.apply_on_release = on_release);
                                            if !on_release {
                                                self.pending_brightness.clear();
                                                self.pending_contrast.clear();
                                                self.pending_boost.clear();
                                            }
                                        }

                                        self.render_graphics_settings(ui);

                                        for m in state.monitors.iter().filter(|m| m.target_verified) {
                                            ui.push_id(("settings", &m.id), |ui| {
                                                ui.add_space(4.0);
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new(&m.friendly_name)
                                                            .size(11.5)
                                                            .strong()
                                                            .color(colors.text),
                                                    );
                                                    self.render_limit_controls(ui, m, LimitKind::Brightness);
                                                });

                                                if m.contrast.is_some() {
                                                    ui.horizontal(|ui| {
                                                    self.render_limit_controls(ui, m, LimitKind::Contrast);
                                                    });
                                                }

                                                let mut sw = m.software_mode;
                                                let software_dimming = flyout_checkbox(ui,
                                                        &mut sw,
                                                        RichText::new("Yazılım karartma (ELMB vb.)")
                                                            .size(11.0)
                                                            .color(colors.secondary),
                                                );
                                                set_accessible_label(
                                                    &software_dimming, &format!("Yazılım karartma — {}", m.friendly_name),
                                                );
                                                focus_outline(ui, &software_dimming);
                                                if software_dimming.changed() {
                                                    self.controller.set_software_mode(&m.id, sw);
                                                }

                                                let mut boost = self.pending_boost.get(&m.id)
                                                    .copied().unwrap_or(m.software_boost);
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new("Yazılım artırma (deneysel):")
                                                            .size(11.0)
                                                            .color(if boost > 0 {
                                                                colors.accent
                                                            } else {
                                                                colors.secondary
                                                            }),
                                                    )
                                                    .on_hover_text(
                                                        "Gamma eğrisiyle orta tonları görsel olarak aydınlatır; panelin gerçek maksimum parlaklığını (nit) artırmaz.",
                                                    );

                                                    ui.with_layout(
                                                        Layout::right_to_left(Align::Center),
                                                        |ui| {
                                                            let reset = ui.add_enabled_ui(boost > 0, |ui| {
                                                                simple_icon_button(
                                                                    ui,
                                                                    SimpleIcon::Reset,
                                                                    colors.secondary,
                                                                    &format!("Yazılım artırmayı kapat — {}", m.friendly_name),
                                                                    None,
                                                                )
                                                            }).inner;
                                                            let previous = boost;
                                                            let editor = software_boost_value(ui, &mut boost, &m.friendly_name);
                                                            let edited = boost != previous;
                                                            ui.spacing_mut().slider_width = 76.0;
                                                            let slider = monitor_slider(
                                                                ui,
                                                                egui::Slider::new(
                                                                    &mut boost,
                                                                    0..=crate::display::gamma::MAX_BOOST_LEVEL,
                                                                )
                                                                .show_value(false)
                                                                .trailing_fill(true),
                                                                true,
                                                                &format!("Yazılım artırma (deneysel) — {}", m.friendly_name),
                                                            );
                                                            let response = if edited || editor.drag_stopped() {
                                                                editor
                                                            } else {
                                                                slider
                                                            };
                                                            if reset.clicked() {
                                                                self.pending_boost.remove(&m.id);
                                                                self.controller.set_software_boost(&m.id, 0);
                                                            } else if let Some(level) = slider_commit_value(
                                                                &response,
                                                                on_release,
                                                                &mut self.pending_boost,
                                                                &m.id,
                                                                boost,
                                                            ) {
                                                                self.controller.set_software_boost(&m.id, level);
                                                            }
                                                        },
                                                    );
                                                });
                                            });
                                        }

                                        if let Some(msg) = &self.feedback_msg {
                                            ui.label(
                                                RichText::new(msg).size(11.0).color(colors.warning),
                                            );
                                        }
                                    }
                                });
                        });

                        // Bottom Windows 11-style compact action bar
                        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                            Frame::new()
                                .fill(colors.footer)
                                .stroke(Stroke::new(1.0_f32, colors.border))
                                .corner_radius(CornerRadius::ZERO)
                                .inner_margin(Margin::symmetric(12, 8))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        // Sync toggle pill
                                        let sync_on = self.config.sync_enabled();
                                        let sync_btn = egui::Button::new(
                                            RichText::new(if sync_on {
                                                "Senkronize"
                                            } else {
                                                "Bağımsız"
                                            })
                                            .size(11.5)
                                            .color(if sync_on {
                                                colors.accent
                                            } else {
                                                colors.secondary
                                            }),
                                        )
                                        .fill(if sync_on {
                                            colors.active
                                        } else {
                                            Color32::TRANSPARENT
                                        })
                                        .stroke(Stroke::new(
                                            1.0_f32,
                                            if sync_on {
                                                colors.accent.gamma_multiply(0.45)
                                            } else {
                                                Color32::TRANSPARENT
                                            },
                                        ))
                                        .corner_radius(CornerRadius::same(5));

                                        ui.horizontal(|ui| {
                                            draw_simple_icon(
                                                ui,
                                                SimpleIcon::Link,
                                                13.0,
                                                if sync_on {
                                                    colors.accent
                                                } else {
                                                    colors.secondary
                                                },
                                            );
                                            let sync = ui.add(sync_btn)
                                                .on_hover_text("Tüm ekranların parlaklığını birlikte ayarla");
                                            sync.widget_info(|| egui::WidgetInfo::selected(
                                                egui::WidgetType::Button, sync.enabled(), sync_on,
                                                "Ekran parlaklığını senkronize et",
                                            ));
                                            focus_outline(ui, &sync);
                                            if sync.clicked() {
                                                self.config
                                                    .update(|c| c.sync_enabled = !c.sync_enabled);
                                            }
                                        });

                                        // Right-aligned utility icons
                                        let tools_width = 3.0 * ICON_BUTTON_SIZE.x
                                            + 2.0 * ui.spacing().item_spacing.x;
                                        right_aligned_row(ui, tools_width, |ui| {
                                            let refresh = ui.add_enabled_ui(!state.scanning, |ui| {
                                                simple_icon_button(
                                                    ui,
                                                    SimpleIcon::Refresh,
                                                    colors.secondary,
                                                    "Ekranları yeniden tara",
                                                    None,
                                                )
                                            }).inner;
                                            if refresh.clicked() {
                                                self.controller.refresh();
                                            }

                                            // Settings gear toggle
                                            if simple_icon_button(
                                                ui,
                                                SimpleIcon::Gear,
                                                if self.show_settings {
                                                    colors.accent
                                                } else {
                                                    colors.secondary
                                                },
                                                "Ayarlar",
                                                Some(self.show_settings),
                                            )
                                                .clicked()
                                            {
                                                if self.show_settings {
                                                    self.commit_limit_drafts(&state.monitors);
                                                    self.pending_boost.clear();
                                                }
                                                self.show_settings = !self.show_settings;
                                            }

                                            if power_icon_button(ui).clicked() {
                                                self.perform_clean_exit(ctx);
                                            }
                                        });
                                    });
                                });
                        });
                    });
            });
        if self.config.save_error() != save_error {
            ctx.request_repaint();
        }
    }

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
        let colors = self.appearance.palette;

        ui.vertical(|ui| {
            // Top label row: Icon + Monitor Name + subtle mode tag + optional limit badge + large percentage
            ui.horizontal(|ui| {
                draw_simple_icon(
                    ui,
                    if monitor.is_internal {
                        SimpleIcon::Laptop
                    } else {
                        SimpleIcon::Monitor
                    },
                    14.0,
                    colors.text,
                );
                ui.label(
                    RichText::new(&monitor.friendly_name)
                        .font(FontId::proportional(13.5))
                        .strong()
                        .color(colors.text),
                );

                let tag = match monitor.backend {
                    BackendKind::Wmi => "WMI",
                    BackendKind::DdcCi => "DDC/CI",
                    BackendKind::SoftwareGamma => "Yazılım",
                    BackendKind::Unavailable => "Kapalı",
                };
                ui.label(RichText::new(tag).size(10.5).color(colors.secondary));

                if range.is_custom() {
                    ui.label(
                        RichText::new(format!("[{}–{}%]", range.min, range.max))
                            .size(10.0)
                            .color(colors.accent),
                    );
                }

                if monitor.software_boost > 0 {
                    ui.label(
                        RichText::new(format!("+{}", monitor.software_boost))
                            .size(10.0)
                            .color(colors.accent),
                    )
                    .on_hover_text(
                        "Deneysel yazılım parlaklık artırma etkin (gamma orta ton yükseltme)",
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
                            self.appearance.disabled_text()
                        } else if is_pending_b {
                            colors.accent
                        } else {
                            colors.text
                        }),
                    );
                });
            });

            ui.add_space(4.0);

            // Clean full-width Windows 11-style brightness slider respecting custom [min..=max]
            ui.horizontal(|ui| {
                draw_simple_icon(ui, SimpleIcon::Sun, 14.0, colors.secondary)
                    .on_hover_text("Parlaklık");
                ui.add_space(4.0);
                ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(160.0);

                let slider = egui::Slider::new(&mut val, range.min..=range.max)
                    .show_value(false)
                    .trailing_fill(true);

                let response = monitor_slider(
                    ui, slider, controllable, &format!("Parlaklık (%) — {}", monitor.friendly_name),
                );
                if let Some(value) = slider_commit_value(
                    &response,
                    apply_on_release,
                    &mut self.pending_brightness,
                    &monitor.id,
                    val,
                ) {
                    self.apply_brightness(all_monitors, &monitor.id, value);
                }
            });

            // Optional DDC/CI Contrast (VCP 0x12) slim slider row for supported external monitors
            if let Some(hw_contrast) = monitor.contrast {
                ui.add_space(4.0);
                let c_range = self.config.contrast_range_for(&monitor.id);
                let initial_c = self
                    .pending_contrast
                    .get(&monitor.id)
                    .copied()
                    .unwrap_or(hw_contrast);
                let mut c_val = c_range.clamp(initial_c);
                let is_pending_c = self.pending_contrast.contains_key(&monitor.id);

                ui.horizontal(|ui| {
                    draw_contrast_icon(ui, 13.5, colors.secondary)
                        .on_hover_text("Kontrast (DDC/CI VCP 0x12)");
                    ui.add_space(4.0);
                    let right_reserve = if c_range.is_custom() { 78.0 } else { 34.0 };
                    ui.spacing_mut().slider_width =
                        (ui.available_width() - right_reserve).max(110.0);

                    let c_slider = egui::Slider::new(&mut c_val, c_range.min..=c_range.max)
                        .show_value(false)
                        .trailing_fill(true);

                    let response = monitor_slider(
                        ui, c_slider, true, &format!("Kontrast (%) — {}", monitor.friendly_name),
                    );
                    if let Some(value) = slider_commit_value(
                        &response,
                        apply_on_release,
                        &mut self.pending_contrast,
                        &monitor.id,
                        c_val,
                    ) {
                        self.apply_contrast(&monitor.id, value);
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(format!("{c_val}")).size(12.5).strong().color(
                            if is_pending_c {
                                colors.accent
                            } else {
                                colors.secondary
                            },
                        ));
                        if c_range.is_custom() {
                            ui.label(
                                RichText::new(format!("[{}–{}%]", c_range.min, c_range.max))
                                    .size(9.5)
                                    .color(colors.accent),
                            );
                        }
                    });
                });
            }

            // Only show warning banner if there is an actual error/lock (e.g. ELMB on)
            if let Some(note) = &monitor.status_note {
                ui.add_space(4.0);
                Frame::new()
                    .fill(colors.warning_background)
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            draw_simple_icon(ui, SimpleIcon::Warning, 12.0, colors.warning);
                            ui.label(RichText::new(note).size(10.5).color(colors.warning));
                        });
                    });
            }
        });
    }
}

#[derive(Clone, Copy)]
enum SimpleIcon {
    Gear,
    Refresh,
    Reset,
    Sun,
    Laptop,
    Monitor,
    Link,
    Warning,
}

fn draw_simple_icon(
    ui: &mut egui::Ui,
    icon: SimpleIcon,
    size: f32,
    color: Color32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_simple_icon(ui.painter(), rect, icon, color);
    }
    response
}

fn software_boost_value(ui: &mut egui::Ui, boost: &mut u32, monitor: &str) -> egui::Response {
    let response = ui
        .add(
            egui::DragValue::new(boost)
                .range(0..=crate::display::gamma::MAX_BOOST_LEVEL)
                .update_while_editing(false),
        )
        .on_hover_text("Değeri yazmak için tıklayın ve Enter’a basın. 0 artırmayı kapatır.");
    set_accessible_label(&response, &format!("Yazılım artırma değeri (%) — {monitor}"));
    focus_outline(ui, &response);
    response
}

fn monitor_slider(
    ui: &mut egui::Ui,
    slider: egui::Slider<'_>,
    enabled: bool,
    label: &str,
) -> egui::Response {
    let response = ui.add_enabled(enabled, slider);
    set_accessible_label(&response, label);
    focus_outline_at(ui, &response, response.rect.expand(2.0));
    response
}

fn flyout_checkbox(ui: &mut egui::Ui, checked: &mut bool, label: RichText) -> egui::Response {
    ui.scope(|ui| {
        // A slider can use the foreground for its track. A checkbox needs a
        // contrasting background so its checkmark remains visible.
        let visuals = ui.visuals_mut();
        let background = visuals.panel_fill;
        let border = Stroke::new(1.0_f32, visuals.text_color());
        for state in [&mut visuals.widgets.inactive, &mut visuals.widgets.hovered, &mut visuals.widgets.active] {
            state.bg_fill = background;
            state.bg_stroke = border;
        }
        ui.checkbox(checked, label)
    }).inner
}

fn set_accessible_label(response: &egui::Response, label: &str) {
    // Keep the slider's range and the text editor's selection information.
    response.ctx.accesskit_node_builder(response.id, |node| node.set_label(label));
}

fn focus_outline(ui: &egui::Ui, response: &egui::Response) {
    focus_outline_at(ui, response, response.rect.shrink(1.0));
}

fn focus_outline_at(ui: &egui::Ui, response: &egui::Response, rect: egui::Rect) {
    if response.gained_focus() && !response.is_pointer_button_down_on() {
        ui.scroll_to_rect(rect, None);
    }
    if response.has_focus() && ui.is_rect_visible(rect) {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(4),
            Stroke::new(2.0_f32, ui.visuals().text_color()),
            egui::StrokeKind::Middle,
        );
    }
}

fn right_aligned_row(ui: &mut egui::Ui, width: f32, contents: impl FnOnce(&mut egui::Ui)) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(width, ICON_BUTTON_SIZE.y),
            Layout::left_to_right(Align::Center),
            contents,
        );
    });
}

fn simple_icon_button(
    ui: &mut egui::Ui,
    icon: SimpleIcon,
    color: Color32,
    label: &str,
    expanded: Option<bool>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(ICON_BUTTON_SIZE, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if response.hovered() || response.is_pointer_button_down_on() {
            painter.rect_filled(rect, CornerRadius::same(5), ui.visuals().faint_bg_color);
        }
        paint_simple_icon(painter, rect.shrink(4.0), icon, color);
    }
    response.widget_info(|| match expanded {
        Some(expanded) => egui::WidgetInfo::selected(egui::WidgetType::Button, response.enabled(), expanded, label),
        None => egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label),
    });
    if let Some(expanded) = expanded {
        response.ctx.accesskit_node_builder(response.id, |node| {
            node.set_expanded(expanded);
        });
    }
    focus_outline(ui, &response);
    response.on_hover_text(label)
}

fn paint_simple_icon(painter: &egui::Painter, rect: egui::Rect, icon: SimpleIcon, color: Color32) {
    let center = rect.center();
    let size = rect.width().min(rect.height());
    let stroke = Stroke::new((size * 0.095).max(1.0), color);
    match icon {
        SimpleIcon::Gear => {
            let inner = size * 0.17;
            let outer = size * 0.34;
            for i in 0..8 {
                let angle = i as f32 * std::f32::consts::TAU / 8.0;
                let direction = Vec2::new(angle.cos(), angle.sin());
                painter.line_segment(
                    [center + direction * inner, center + direction * outer],
                    stroke,
                );
            }
            painter.circle_stroke(center, size * 0.3, stroke);
            painter.circle_stroke(center, size * 0.1, stroke);
        }
        SimpleIcon::Refresh | SimpleIcon::Reset => {
            let radius = size * 0.31;
            let start = 0.45;
            let end = std::f32::consts::TAU - 0.7;
            let points: Vec<egui::Pos2> = (0..=20)
                .map(|i| {
                    let angle = start + (end - start) * i as f32 / 20.0;
                    egui::pos2(
                        center.x + radius * angle.cos(),
                        center.y + radius * angle.sin(),
                    )
                })
                .collect();
            painter.add(egui::Shape::line(points, stroke));
            let tip = egui::pos2(center.x + radius * end.cos(), center.y + radius * end.sin());
            let tangent = end + std::f32::consts::FRAC_PI_2;
            let head_len = size * 0.22;
            for offset in [-0.75_f32, 0.75] {
                let angle = tangent + std::f32::consts::PI + offset;
                painter.line_segment(
                    [
                        tip,
                        egui::pos2(
                            tip.x + head_len * angle.cos(),
                            tip.y + head_len * angle.sin(),
                        ),
                    ],
                    stroke,
                );
            }
        }
        SimpleIcon::Sun => {
            painter.circle_stroke(center, size * 0.19, stroke);
            for i in 0..8 {
                let angle = i as f32 * std::f32::consts::TAU / 8.0;
                let direction = Vec2::new(angle.cos(), angle.sin());
                painter.line_segment(
                    [
                        center + direction * size * 0.31,
                        center + direction * size * 0.43,
                    ],
                    stroke,
                );
            }
        }
        SimpleIcon::Laptop | SimpleIcon::Monitor => {
            let screen = egui::Rect::from_center_size(
                center - Vec2::new(0.0, size * 0.06),
                Vec2::new(size * 0.66, size * 0.45),
            );
            painter.rect_stroke(
                screen,
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
            if matches!(icon, SimpleIcon::Laptop) {
                painter.line_segment(
                    [
                        egui::pos2(center.x - size * 0.46, center.y + size * 0.28),
                        egui::pos2(center.x + size * 0.46, center.y + size * 0.28),
                    ],
                    stroke,
                );
            } else {
                painter.line_segment(
                    [
                        egui::pos2(center.x, center.y + size * 0.18),
                        egui::pos2(center.x, center.y + size * 0.36),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        egui::pos2(center.x - size * 0.2, center.y + size * 0.38),
                        egui::pos2(center.x + size * 0.2, center.y + size * 0.38),
                    ],
                    stroke,
                );
            }
        }
        SimpleIcon::Link => {
            painter.circle_stroke(center - Vec2::new(size * 0.14, 0.0), size * 0.2, stroke);
            painter.circle_stroke(center + Vec2::new(size * 0.14, 0.0), size * 0.2, stroke);
            painter.line_segment(
                [
                    center - Vec2::new(size * 0.08, 0.0),
                    center + Vec2::new(size * 0.08, 0.0),
                ],
                stroke,
            );
        }
        SimpleIcon::Warning => {
            let top = egui::pos2(center.x, center.y - size * 0.4);
            let left = egui::pos2(center.x - size * 0.4, center.y + size * 0.34);
            let right = egui::pos2(center.x + size * 0.4, center.y + size * 0.34);
            painter.line_segment([top, left], stroke);
            painter.line_segment([left, right], stroke);
            painter.line_segment([right, top], stroke);
            painter.line_segment(
                [
                    egui::pos2(center.x, center.y - size * 0.16),
                    egui::pos2(center.x, center.y + size * 0.08),
                ],
                stroke,
            );
            painter.circle_filled(
                egui::pos2(center.x, center.y + size * 0.23),
                stroke.width * 0.65,
                color,
            );
        }
    }
}

/// Draws a crisp half-filled circle contrast icon using vector primitives so it never
/// depends on font glyph coverage.
fn draw_contrast_icon(ui: &mut egui::Ui, size: f32, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let center = rect.center();
        let r = (size * 0.42).max(3.0);

        // Filled left semicircle (from 90° bottom clockwise through 180° left to 270° top)
        const STEPS: usize = 16;
        let mut points = Vec::with_capacity(STEPS + 1);
        for i in 0..=STEPS {
            let t = i as f32 / STEPS as f32;
            let angle = std::f32::consts::FRAC_PI_2 + t * std::f32::consts::PI;
            points.push(egui::pos2(
                center.x + r * angle.cos(),
                center.y + r * angle.sin(),
            ));
        }
        painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
        painter.circle_stroke(center, r, Stroke::new(1.3_f32, color));
    }
    response
}

/// Draws a clickable Windows 11-style power/exit icon button using vector primitives
/// (open top arc + vertical stem) so it never renders as a missing-glyph box.
fn power_icon_button(ui: &mut egui::Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(ICON_BUTTON_SIZE, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if response.hovered() || response.is_pointer_button_down_on() {
            painter.rect_filled(rect, CornerRadius::same(5), ui.visuals().faint_bg_color);
        }

        let color = if response.hovered() || response.is_pointer_button_down_on() {
            ui.visuals().text_color()
        } else {
            ui.visuals().weak_text_color()
        };
        let stroke = Stroke::new(1.5_f32, color);
        let center = rect.center() + Vec2::new(0.0, 0.5);
        let r = 5.0_f32;

        // Open circle arc leaving a ~70° gap at 12 o'clock (-90°)
        const STEPS: usize = 24;
        let start = -std::f32::consts::FRAC_PI_2 + 0.62;
        let end = 3.0 * std::f32::consts::FRAC_PI_2 - 0.62;
        let arc_points: Vec<egui::Pos2> = (0..=STEPS)
            .map(|i| {
                let t = i as f32 / STEPS as f32;
                let a = start + t * (end - start);
                egui::pos2(center.x + r * a.cos(), center.y + r * a.sin())
            })
            .collect();
        painter.add(egui::Shape::line(arc_points, stroke));

        // Vertical top power stem
        painter.line_segment(
            [
                egui::pos2(center.x, center.y - r - 1.2),
                egui::pos2(center.x, center.y - 0.8),
            ],
            stroke,
        );
    }
    let label = "DimKit'ten çık";
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label));
    focus_outline(ui, &response);
    response.on_hover_text(label)
}

/// Calculates the bottom-right logical (x, y) position directly above the Windows taskbar.
fn tray_geometry(
    tray: Option<RECT>,
    fallback: (i32, i32),
    height: f32,
    scale: f32,
) -> Option<(egui::Pos2, Vec2)> {
    unsafe {
        let monitor = match tray {
            Some(rect) => MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST),
            None => {
                let (x, y) = fallback;
                MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST)
            }
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let (origin, size) = flyout_rect(info.rcMonitor, info.rcWork, tray, height, scale);
        // Recomputed at each frame, including the scale change after crossing monitors.
        Some((egui::pos2(origin.x / scale, origin.y / scale), size / scale))
    }
}

fn flyout_rect(
    screen: RECT,
    work: RECT,
    tray: Option<RECT>,
    height: f32,
    scale: f32,
) -> (Vec2, Vec2) {
    let work_min = Vec2::new(work.left as f32, work.top as f32);
    let work_max = Vec2::new(work.right as f32, work.bottom as f32);
    let available = work_max - work_min;
    let margin = (available * 0.1).min(Vec2::splat(MARGIN_FROM_EDGE * scale));
    let size = (Vec2::new(FLYOUT_WIDTH, height) * scale)
        .min(available - 2.0 * margin)
        .max(Vec2::splat(1.0));
    let inset_min = work_min + margin;
    let inset_max = work_max - margin;
    let mut origin = inset_max - size;
    if let Some(tray) = tray {
        let center = Vec2::new(
            (tray.left as f32 + tray.right as f32) * 0.5,
            (tray.top as f32 + tray.bottom as f32) * 0.5,
        );
        let distances = [
            (center.y - screen.top as f32).abs(),
            (center.y - screen.bottom as f32).abs(),
            (center.x - screen.left as f32).abs(),
            (center.x - screen.right as f32).abs(),
        ];
        let in_reserved_area = [
            center.y < work_min.y,
            center.y >= work_max.y,
            center.x < work_min.x,
            center.x >= work_max.x,
        ];
        let edge = (0..distances.len()).min_by(|&a, &b| {
            in_reserved_area[b]
                .cmp(&in_reserved_area[a])
                .then_with(|| distances[a].total_cmp(&distances[b]))
        });
        origin = match edge {
            Some(0) => Vec2::new(center.x - size.x * 0.5, inset_min.y),
            Some(2) => Vec2::new(inset_min.x, center.y - size.y * 0.5),
            Some(3) => Vec2::new(inset_max.x - size.x, center.y - size.y * 0.5),
            _ => Vec2::new(center.x - size.x * 0.5, inset_max.y - size.y),
        };
    }
    (
        origin.max(inset_min).min((inset_max - size).max(inset_min)),
        size,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_button_exposes_expanded_state_and_activates_from_visible_focus() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut focused = false;
        let mut activated = false;
        let mut draw = |events| {
            let input = egui::RawInput { events, ..Default::default() };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let button = simple_icon_button(
                        ui, SimpleIcon::Gear, Color32::WHITE, "Ayarlar", Some(true),
                    );
                    focused = button.has_focus();
                    activated = button.clicked();
                });
            })
        };
        let initial = draw(vec![]);
        let tabbed = draw(vec![pressed(Key::Tab)]);
        let entered = draw(vec![pressed(Key::Enter)]);

        let tree = initial.platform_output.accesskit_update.unwrap();
        let (button_id, button) = tree.nodes.iter()
            .find(|(_, node)| node.label() == Some("Ayarlar"))
            .unwrap();
        assert_eq!(button.role(), egui::accesskit::Role::Button);
        assert_eq!(button.is_expanded(), Some(true));
        assert_eq!(button.toggled(), Some(egui::accesskit::Toggled::True));
        assert_eq!(tabbed.platform_output.accesskit_update.unwrap().focus, *button_id);
        assert!(tabbed.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Rect(rect) if rect.stroke.width == 2.0 && rect.rect.size() == Vec2::new(22.0, 20.0)
        )));
        assert!(focused && activated);
        assert!(entered.platform_output.events.iter().any(|event|
            matches!(event, egui::output::OutputEvent::Clicked(_))
        ));
    }

    #[test]
    fn monitor_controls_keep_names_roles_and_values_in_the_accessibility_tree() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut drafts = LimitDrafts::default();
        let mut brightness = 60_u32;
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                monitor_slider(
                    ui, egui::Slider::new(&mut brightness, 20..=85).show_value(false),
                    true, "Parlaklık (%) — Panel",
                );
                limit_text_input(
                    &mut drafts, ui, "device-path", "Panel", LimitKind::Contrast,
                    LimitBound::Max, BrightnessRange::sanitized(10, 90),
                );
            });
        });
        let tree = output.platform_output.accesskit_update.unwrap();
        let find = |label| {
            tree.nodes.iter().find_map(|(_, node)| (node.label() == Some(label)).then_some(node)).unwrap()
        };
        let slider = find("Parlaklık (%) — Panel");
        assert_eq!(slider.role(), egui::accesskit::Role::Slider);
        assert_eq!(slider.numeric_value(), Some(60.0));
        assert_eq!(slider.min_numeric_value(), Some(20.0));
        assert_eq!(slider.max_numeric_value(), Some(85.0));
        let editor = find("Kontrast üst sınırı (%) — Panel");
        assert_eq!(editor.role(), egui::accesskit::Role::TextInput);
        assert_eq!(editor.value(), Some("90"));
    }

    #[test]
    fn software_boost_value_accepts_typing_and_commits_on_enter() {
        let ctx = egui::Context::default();
        let mut boost = 15;
        let mut frame = |events| {
            let mut rect = egui::Rect::NOTHING;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        rect = software_boost_value(ui, &mut boost, "Panel").rect;
                    });
                },
            );
            (rect, boost)
        };
        let pos = frame(vec![]).0.center();
        let pointer_button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(pos), pointer_button(true)]);
        frame(vec![pointer_button(false)]);
        assert_eq!(frame(vec![egui::Event::Text("42".into())]).1, 15);
        assert_eq!(frame(vec![pressed(Key::Enter)]).1, 42);
        assert_eq!(frame(vec![]).1, 42);
    }

    #[test]
    fn slider_commits_only_at_the_requested_time() {
        use egui::response::Flags;

        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut response = ui.label("");
                let mut pending = HashMap::from([("other".to_owned(), 25)]);

                response.flags = Flags::DRAGGED | Flags::CHANGED;
                assert_eq!(
                    slider_commit_value(&response, true, &mut pending, "panel", 60),
                    None
                );
                assert_eq!(pending.get("panel"), Some(&60));

                response.flags = Flags::DRAG_STOPPED;
                assert_eq!(
                    slider_commit_value(&response, true, &mut pending, "panel", 50),
                    Some(60)
                );
                assert!(!pending.contains_key("panel"));

                for (flags, apply_on_release) in [
                    (Flags::CHANGED | Flags::DRAG_STOPPED, true),
                    (Flags::CHANGED, true),
                    (Flags::CHANGED | Flags::DRAGGED, false),
                ] {
                    pending.insert("panel".to_owned(), 60);
                    response.flags = flags;
                    assert_eq!(
                        slider_commit_value(&response, apply_on_release, &mut pending, "panel", 70),
                        Some(70)
                    );
                    assert!(!pending.contains_key("panel"));
                }
                assert_eq!(pending.get("other"), Some(&25));
            });
        });
    }

    fn test_app() -> DimKitApp {
        DimKitApp {
            window_title: "headless-test".into(),
            appearance: Appearance::standard(egui::Theme::Dark),
            controller: UiController::Test { writes: std::cell::RefCell::new(Vec::new()) },
            tray: None,
            config: ConfigStore::new_ephemeral(AppConfig::default()),
            active_renderer: RenderBackend::OpenGl,
            autostart: Arc::new(AtomicBool::new(false)),
            window_visible: Arc::new(AtomicBool::new(true)),
            quit_requested: Arc::new(AtomicBool::new(false)),
            tray_registered: false,
            show_requested: Arc::new(AtomicBool::new(false)),
            exiting: false,
            initial_hide_pending: false,
            show_settings: true,
            startup_warning: false,
            shown_at: Instant::now(),
            was_focused: false,
            last_focus_hide: Arc::new(Mutex::new(None)),
            last_geometry: None,
            anchor_fallback: (0, 0),
            feedback_msg: None,
            pending_brightness: HashMap::new(),
            pending_contrast: HashMap::new(),
            pending_boost: HashMap::new(),
            limit_drafts: LimitDrafts::default(),
            test_actions: Vec::new(),
            test_present: true,
            test_verified: true,
        }
    }

    fn app_frame(app: &mut DimKitApp, ctx: &egui::Context, events: Vec<egui::Event>, focused: bool, close: bool) {
        let mut input = egui::RawInput { events, focused, ..Default::default() };
        let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        viewport.focused = Some(focused);
        if close { viewport.events.push(egui::ViewportEvent::Close); }
        let _ = ctx.run(input, |ctx| app.update_ui(ctx));
    }

    #[test]
    fn application_exit_paths_process_the_last_text_event_once() {
        for path in 0..3 {
            let mut app = test_app();
            let ctx = egui::Context::default();
            let field = LimitKind::Brightness.field("panel", LimitBound::Max);
            ctx.memory_mut(|memory| memory.request_focus(field));
            app_frame(&mut app, &ctx, vec![], true, false);
            // Use egui's normal selection and text editing, including the final
            // character that arrives in the same frame as the exit request.
            app_frame(&mut app, &ctx, vec![pressed(Key::Backspace), pressed(Key::Backspace),
                pressed(Key::Backspace), egui::Event::Text("8".into())], true, false);
            assert!(ctx.memory(|memory| memory.has_focus(field)));
            assert_eq!(app.limit_drafts.text(field, 100), "8");
            if path == 1 { app.quit_requested.store(true, Ordering::SeqCst); }
            if path == 2 { app.test_actions.push(TrayAction::Quit); }
            app_frame(&mut app, &ctx, vec![egui::Event::Text("0".into())], true, path == 0);
            assert!(app.exiting);
            assert_eq!(app.config.range_for("panel").max, 80);
            assert!(app.limit_drafts.0.is_empty());
            let UiController::Test { writes } = &app.controller else { unreachable!() };
            assert_eq!(writes.borrow().len(), 1);
            assert_eq!(writes.borrow()[0].2, 80);
        }
    }

    #[test]
    fn application_tray_hide_processes_last_text_event_once() {
        let mut app = test_app();
        let ctx = egui::Context::default();
        let field = LimitKind::Brightness.field("panel", LimitBound::Max);
        ctx.memory_mut(|memory| memory.request_focus(field));
        app_frame(&mut app, &ctx, vec![], true, false);
        app_frame(&mut app, &ctx, vec![pressed(Key::Backspace), pressed(Key::Backspace),
            pressed(Key::Backspace), egui::Event::Text("8".into())], true, false);
        app.test_actions.push(TrayAction::HideWindow);
        app_frame(&mut app, &ctx, vec![egui::Event::Text("0".into())], true, false);
        assert!(!app.window_visible.load(Ordering::SeqCst));
        assert_eq!(app.config.range_for("panel").max, 80);
        let UiController::Test { writes } = &app.controller else { unreachable!() };
        assert_eq!(writes.borrow().len(), 1);
        assert_eq!(writes.borrow()[0].2, 80);
    }

    #[test]
    fn application_focus_loss_processes_last_text_event() {
        let mut app = test_app();
        let ctx = egui::Context::default();
        let field = LimitKind::Brightness.field("panel", LimitBound::Max);
        ctx.memory_mut(|memory| memory.request_focus(field));
        app_frame(&mut app, &ctx, vec![], true, false);
        app_frame(&mut app, &ctx, vec![pressed(Key::Backspace), pressed(Key::Backspace),
            pressed(Key::Backspace), egui::Event::Text("8".into())], true, false);
        app_frame(&mut app, &ctx, vec![egui::Event::Text("0".into())], false, false);
        assert_eq!(app.config.range_for("panel").max, 80);
        let UiController::Test { writes } = &app.controller else { unreachable!() };
        assert_eq!(writes.borrow().len(), 1);
        assert_eq!(writes.borrow()[0].2, 80);
    }

    #[test]
    fn application_exit_cancels_escape_and_does_not_repeat_writes_on_exit_callback() {
        for cancel in [false, true] {
            let mut app = test_app();
            let ctx = egui::Context::default();
            let field = LimitKind::Brightness.field("panel", LimitBound::Max);
            ctx.memory_mut(|memory| memory.request_focus(field));
            app_frame(&mut app, &ctx, vec![], true, false);
            app_frame(&mut app, &ctx, vec![pressed(Key::Backspace), pressed(Key::Backspace),
                pressed(Key::Backspace), egui::Event::Text("80".into())], true, false);
            let events = if cancel { vec![pressed(Key::Escape)] } else { vec![] };
            app_frame(&mut app, &ctx, events, true, true);
            eframe::App::on_exit(&mut app, None);
            assert_eq!(app.config.range_for("panel").max, if cancel { 100 } else { 80 });
            let UiController::Test { writes } = &app.controller else { unreachable!() };
            assert_eq!(writes.borrow().len(), if cancel { 0 } else { 1 });
        }
    }

    #[test]
    fn disappearing_monitor_retains_first_edit_arriving_with_close() {
        let mut app = test_app();
        let ctx = egui::Context::default();
        let field = LimitKind::Brightness.field("panel", LimitBound::Max);
        ctx.memory_mut(|memory| memory.request_focus(field));
        app_frame(&mut app, &ctx, vec![], true, false);
        app.test_present = false;
        app_frame(&mut app, &ctx, vec![pressed(Key::Backspace), pressed(Key::Backspace),
            pressed(Key::Backspace), egui::Event::Text("80".into())], true, true);
        assert_eq!(app.config.range_for("panel").max, 80);
        let UiController::Test { writes } = &app.controller else { unreachable!() };
        assert!(writes.borrow().is_empty());
    }

    #[test]
    fn application_exit_retains_absent_or_unverified_draft_without_write() {
        for (present, verified) in [(false, false), (true, false)] {
            let mut app = test_app();
            let ctx = egui::Context::default();
            let field = LimitKind::Brightness.field("panel", LimitBound::Max);
            ctx.memory_mut(|memory| memory.request_focus(field));
            app_frame(&mut app, &ctx, vec![], true, false);
            app_frame(&mut app, &ctx, vec![pressed(Key::Backspace), pressed(Key::Backspace),
                pressed(Key::Backspace), egui::Event::Text("8".into())], true, false);
            app.test_present = present;
            app.test_verified = verified;
            app_frame(&mut app, &ctx, vec![egui::Event::Text("0".into())], true, true);
            assert_eq!(app.config.range_for("panel").max, 80);
            let UiController::Test { writes } = &app.controller else { unreachable!() };
            assert!(writes.borrow().is_empty());
        }
    }

    struct LimitEditorTest {
        ctx: egui::Context,
        drafts: LimitDrafts,
        config: ConfigStore,
        writes: Vec<u32>,
        target_present: bool,
        target_verified: bool,
        saw_close_requested: bool,
    }

    #[derive(Clone, Copy)]
    enum LimitFrameAction {
        None,
        CloseRequested,
        TrayQuit,
        Hide,
        Show,
        SettingsClose,
    }

    impl LimitEditorTest {
        fn new() -> Self {
            Self {
                ctx: egui::Context::default(),
                drafts: LimitDrafts::default(),
                config: ConfigStore::new_ephemeral(AppConfig::default()),
                writes: Vec::new(),
                target_present: true,
                target_verified: true,
                saw_close_requested: false,
            }
        }

        fn frame(&mut self, events: Vec<egui::Event>, focus: Option<bool>, action: LimitFrameAction) {
            let field = LimitKind::Brightness.field("panel", LimitBound::Max);
            let mut input = egui::RawInput { events, ..Default::default() };
            if matches!(action, LimitFrameAction::CloseRequested) {
                input.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
            }
            let _ = self.ctx.run(input, |ctx| {
                let (_cancelled, exit) = limit_frame_start(
                    ctx,
                    &mut self.drafts,
                    matches!(action, LimitFrameAction::TrayQuit),
                );
                self.saw_close_requested = ctx.input(|input| input.viewport().close_requested());
                if exit || matches!(action, LimitFrameAction::Hide | LimitFrameAction::Show | LimitFrameAction::SettingsClose) {
                    let target = LimitTarget {
                        id: "panel", verified: self.target_verified,
                        brightness: Some(90), contrast: None,
                    };
                    let targets = if self.target_present { std::slice::from_ref(&target) } else { &[] };
                    flush_limit_drafts(&self.config, &mut self.drafts, targets, |_, _, value| {
                        self.writes.push(value);
                    });
                    if exit || matches!(action, LimitFrameAction::Hide) {
                        return;
                    }
                }
                if focus == Some(true) {
                    ctx.memory_mut(|memory| memory.request_focus(field));
                } else if focus == Some(false) {
                    ctx.memory_mut(|memory| memory.surrender_focus(field));
                }
                let range = self.config.range_for("panel");
                let mut limit = None;
                egui::CentralPanel::default().show(ctx, |ui| {
                    limit = limit_text_input(&mut self.drafts, ui, "panel", "panel", LimitKind::Brightness, LimitBound::Max, range);
                });
                if let Some(limit) = limit {
                    commit_monitor_limit(&self.config, LimitKind::Brightness, "panel", limit,
                        Some(90), |value| self.writes.push(value));
                }
            });
        }
    }

    fn pressed(key: Key) -> egui::Event {
        egui::Event::Key {
            key, physical_key: None, pressed: true, repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn egui_enter_commits_partial_typing_once() {
        let mut editor = LimitEditorTest::new();
        editor.frame(vec![], Some(true), LimitFrameAction::None);
        let field = LimitKind::Brightness.field("panel", LimitBound::Max);
        editor.drafts.change(field, String::new());
        editor.frame(vec![egui::Event::Text("8".into())], None, LimitFrameAction::None);
        assert!(editor.ctx.memory(|memory| memory.has_focus(field)));
        assert_eq!(editor.drafts.text(field, 100), "8");
        assert_eq!(editor.config.range_for("panel").max, 100);
        assert!(editor.writes.is_empty());
        editor.frame(vec![egui::Event::Text("0".into()), pressed(Key::Enter)], None, LimitFrameAction::None);
        assert!(!editor.ctx.memory(|memory| memory.has_focus(field)));
        editor.frame(vec![], None, LimitFrameAction::None);
        assert_eq!(editor.config.range_for("panel").max, 80);
        assert!(editor.drafts.0.is_empty());
        assert_eq!(editor.writes, [80]);
    }

    #[test]
    fn egui_escape_wins_over_blur_reopen_and_exit() {
        for action in [LimitFrameAction::None, LimitFrameAction::CloseRequested, LimitFrameAction::TrayQuit] {
            let mut editor = LimitEditorTest::new();
            editor.frame(vec![], Some(true), LimitFrameAction::None);
            let field = LimitKind::Brightness.field("panel", LimitBound::Max);
            assert!(editor.ctx.memory(|memory| memory.has_focus(field)));
            editor.drafts.identify(field, "panel", LimitKind::Brightness, LimitBound::Max);
            editor.drafts.change(field, "80".into());
            editor.frame(vec![pressed(Key::Escape)], Some(false), action);
            if matches!(action, LimitFrameAction::CloseRequested) {
                assert!(editor.saw_close_requested);
            }
            assert!(!editor.ctx.memory(|memory| memory.has_focus(field)));
            editor.frame(vec![], Some(true), LimitFrameAction::None);
            assert_eq!(editor.config.range_for("panel").max, 100);
            assert_eq!(editor.drafts.text(field, 100), "100");
            assert!(editor.drafts.0.is_empty());
            assert!(editor.writes.is_empty());
        }
    }

    #[test]
    fn egui_blur_and_close_commit_valid_drafts_without_reopen_replay() {
        for action in [LimitFrameAction::None, LimitFrameAction::CloseRequested, LimitFrameAction::TrayQuit,
            LimitFrameAction::Hide, LimitFrameAction::Show, LimitFrameAction::SettingsClose] {
            for text in ["80", "", "invalid"] {
                let mut editor = LimitEditorTest::new();
                editor.frame(vec![], Some(true), LimitFrameAction::None);
                let field = LimitKind::Brightness.field("panel", LimitBound::Max);
                assert!(editor.ctx.memory(|memory| memory.has_focus(field)));
                editor.drafts.identify(field, "panel", LimitKind::Brightness, LimitBound::Max);
                editor.drafts.change(field, text.into());
                editor.frame(vec![], Some(false), action);
                if matches!(action, LimitFrameAction::CloseRequested) {
                    assert!(editor.saw_close_requested);
                }
                assert!(!editor.ctx.memory(|memory| memory.has_focus(field)));
                editor.frame(vec![], Some(true), LimitFrameAction::Show);
                let expected = if text == "80" { 80 } else { 100 };
                assert_eq!(editor.config.range_for("panel").max, expected);
                assert_eq!(editor.drafts.text(field, expected), expected.to_string());
                assert!(editor.drafts.0.is_empty());
                assert_eq!(editor.writes, if text == "80" { vec![80] } else { vec![] });
            }
        }
    }

    #[test]
    fn missing_monitor_exit_preserves_valid_limit_without_a_write() {
        for action in [LimitFrameAction::CloseRequested, LimitFrameAction::TrayQuit] {
            for (present, verified) in [(false, false), (true, false)] {
                let mut editor = LimitEditorTest::new();
                editor.frame(vec![], Some(true), LimitFrameAction::None);
                let field = LimitKind::Brightness.field("panel", LimitBound::Max);
                editor.drafts.identify(field, "panel", LimitKind::Brightness, LimitBound::Max);
                editor.drafts.change(field, "80".into());
                editor.target_present = present;
                editor.target_verified = verified;
                editor.frame(vec![], None, action);
                if matches!(action, LimitFrameAction::CloseRequested) {
                    assert!(editor.saw_close_requested);
                }
                assert_eq!(editor.config.range_for("panel").max, 80);
                assert_eq!(editor.drafts.text(field, 80), "80");
                assert!(editor.drafts.0.is_empty());
                assert!(editor.drafts.1.is_empty());
                assert!(editor.writes.is_empty());
            }
        }
    }

    #[test]
    fn partial_limit_typing_changes_only_the_draft() {
        let store = ConfigStore::new_ephemeral(AppConfig::default());
        let field = LimitKind::Brightness.field("panel", LimitBound::Max);
        let mut drafts = LimitDrafts::default();
        let range = store.range_for("panel");
        drafts.change(field, "8".to_owned());
        assert_eq!(drafts.text(field, range.max), "8");
        assert_eq!(store.range_for("panel"), range);
        assert_eq!(store.contrast_range_for("panel"), range);
        drafts.cancel(field);
        assert_eq!(drafts.text(field, range.max), "100");
        assert_eq!(drafts.commit(field, LimitBound::Max, range), None);
    }

    #[test]
    fn committed_brightness_limit_is_saved_before_one_hardware_request() {
        let store = ConfigStore::new_ephemeral(AppConfig::default());
        let kind = LimitKind::Brightness;
        let field = kind.field("panel", LimitBound::Max);
        let mut drafts = LimitDrafts::default();
        let mut writes = Vec::new();
        for text in ["8", "80"] {
            drafts.change(field, text.to_owned());
            assert_eq!(store.range_for("panel"), BrightnessRange::default());
            assert!(writes.is_empty());
        }
        for _ in 0..2 {
            if let Some(range) = drafts.commit(field, LimitBound::Max, store.range_for("panel")) {
                commit_monitor_limit(&store, kind, "panel", range, Some(90), |requested| {
                    let worker_range = store.range_for("panel");
                    assert_eq!(worker_range.max, 80);
                    assert_eq!(worker_range.clamp(requested), 80);
                    writes.push(requested);
                });
            }
        }
        assert_eq!(store.range_for("panel").max, 80);
        assert_eq!(writes, [80]);
    }

    #[test]
    fn empty_or_invalid_drafts_restore_committed_text() {
        let range = BrightnessRange { min: 10, max: 80 };
        let field = LimitKind::Brightness.field("panel", LimitBound::Max);
        let mut drafts = LimitDrafts::default();
        for invalid in ["", "  ", "eighty"] {
            drafts.change(field, invalid.to_owned());
            assert_eq!(drafts.commit(field, LimitBound::Max, range), None);
            assert_eq!(drafts.text(field, range.max), "80");
        }
    }

    #[test]
    fn limits_clamp_only_on_commit_and_cancel_restores_text() {
        let range = BrightnessRange { min: 10, max: 80 };
        let mut drafts = LimitDrafts::default();
        let max = LimitKind::Brightness.field("panel", LimitBound::Max);
        drafts.change(max, "150".into());
        assert_eq!(drafts.text(max, range.max), "150");
        assert_eq!(
            drafts.commit(max, LimitBound::Max, range),
            Some(BrightnessRange { min: 10, max: 100 })
        );
        let min = LimitKind::Contrast.field("panel", LimitBound::Min);
        drafts.change(min, "-5".into());
        assert_eq!(drafts.text(min, range.min), "-5");
        drafts.cancel(min);
        assert_eq!(drafts.text(min, range.min), "10");
        assert_eq!(drafts.commit(min, LimitBound::Min, range), None);
        drafts.change(min, "-5".into());
        assert_eq!(
            drafts.commit(min, LimitBound::Min, range),
            Some(BrightnessRange { min: 0, max: 80 })
        );
    }

    #[test]
    fn contrast_and_brightness_limits_commit_independently() {
        let store = ConfigStore::new_ephemeral(AppConfig::default());
        let mut drafts = LimitDrafts::default();
        let brightness = LimitKind::Brightness.field("panel", LimitBound::Max);
        let contrast = LimitKind::Contrast.field("panel", LimitBound::Max);
        drafts.change(brightness, "8".to_owned());
        drafts.change(contrast, "60".to_owned());
        let limit = drafts
            .commit(contrast, LimitBound::Max, store.contrast_range_for("panel"))
            .unwrap();
        commit_monitor_limit(
            &store,
            LimitKind::Contrast,
            "panel",
            limit,
            Some(70),
            |value| assert_eq!(value, 60),
        );
        assert_eq!(store.range_for("panel").max, 100);
        assert_eq!(drafts.text(brightness, 100), "8");
        drafts.change(brightness, "80".to_owned());
        let limit = drafts
            .commit(brightness, LimitBound::Max, store.range_for("panel"))
            .unwrap();
        commit_monitor_limit(
            &store,
            LimitKind::Brightness,
            "panel",
            limit,
            Some(90),
            |value| assert_eq!(value, 80),
        );
        assert_eq!(store.range_for("panel").max, 80);
        assert_eq!(store.contrast_range_for("panel").max, 60);
    }

    #[test]
    fn flyout_fits_short_secondary_monitor_and_opens_below_top_tray() {
        let screen = RECT {
            left: -900,
            top: 0,
            right: 0,
            bottom: 440,
        };
        let work = RECT { top: 40, ..screen };
        let tray = RECT {
            left: -36,
            top: 14,
            right: -6,
            bottom: 32,
        };
        let (position, size) = flyout_rect(screen, work, Some(tray), 1200.0, 1.25);
        assert_eq!(position.y, 55.0);
        assert!(position.x >= work.left as f32);
        assert!(position.x + size.x <= work.right as f32);
        assert!(position.y + size.y <= work.bottom as f32);
    }

    #[test]
    fn flyout_opens_inside_a_left_taskbar_even_at_the_bottom_corner() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1000,
            bottom: 640,
        };
        let work = RECT { left: 50, ..screen };
        let tray = RECT {
            left: 12,
            top: 618,
            right: 36,
            bottom: 636,
        };
        let (position, _) = flyout_rect(screen, work, Some(tray), 200.0, 1.0);
        assert_eq!(position.x, 62.0);
    }
}
