use crate::config;
use eframe::egui;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindow, PostMessageW,
    SetForegroundWindow, SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOZORDER,
    SW_SHOW, WM_CLOSE,
};

static FLYOUT_HWND: AtomicIsize = AtomicIsize::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    HideWindow,
    ToggleAutostart,
    Quit,
}

pub struct AppTray {
    _tray_icon: TrayIcon,
    autostart_item: CheckMenuItem,
    pending_actions: Arc<Mutex<Vec<TrayAction>>>,
}

fn is_own_window(hwnd: HWND, expected_pid: u32) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid == expected_pid
    }
}

struct FindOwnWindowState<'a> {
    expected_pid: u32,
    expected_title: &'a str,
    found: Option<HWND>,
}

unsafe extern "system" fn enum_own_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = &mut *(lparam.0 as *mut FindOwnWindowState<'_>);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != state.expected_pid {
        return BOOL(1);
    }

    let mut buf = [0u16; 256];
    let len = GetWindowTextW(hwnd, &mut buf);
    if len > 0 {
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        if title == state.expected_title {
            state.found = Some(hwnd);
            return BOOL(0);
        }
    }

    BOOL(1)
}

/// Resolves the flyout's `HWND` by matching both our own process ID and window title,
/// caching the verified handle to avoid matching unrelated windows via title-only `FindWindowW`.
fn find_flyout_hwnd(window_title: &str) -> Option<HWND> {
    let pid = std::process::id();
    let cached = FLYOUT_HWND.load(Ordering::Acquire);
    if cached != 0 {
        let hwnd = HWND(cached as *mut _);
        if is_own_window(hwnd, pid) {
            return Some(hwnd);
        }
        FLYOUT_HWND.store(0, Ordering::Release);
    }

    let mut state = FindOwnWindowState {
        expected_pid: pid,
        expected_title: window_title,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_own_window_proc),
            LPARAM(&mut state as *mut FindOwnWindowState<'_> as isize),
        );
    }
    if let Some(hwnd) = state.found {
        FLYOUT_HWND.store(hwnd.0 as isize, Ordering::Release);
        return Some(hwnd);
    }
    None
}

/// Coalesces visibility actions so a queued `HideWindow` (not drained while parked off-screen)
/// cannot run right before a subsequent `ShowWindow` and cause a redundant hide/show flicker.
fn push_visibility_action(queue: &mut Vec<TrayAction>, action: TrayAction) {
    queue.retain(|a| !matches!(a, TrayAction::ShowWindow | TrayAction::HideWindow));
    queue.push(action);
}

pub fn win32_apply_win11_corners(window_title: &str) {
    if let Some(hwnd) = find_flyout_hwnd(window_title) {
        let pref = DWMWCP_ROUND;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &pref as *const _ as *const _,
                std::mem::size_of_val(&pref) as u32,
            );
        }
    }
}

pub fn win32_show_flyout(window_title: &str) {
    if let Some(hwnd) = find_flyout_hwnd(window_title) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// Parks the frameless tool-window at a 1x1 off-screen coordinate instead of calling `SW_HIDE`.
/// On Windows, `SW_HIDE` suppresses `WM_PAINT` forever, which leaves `eframe 0.31` permanently
/// stuck in `ControlFlow::Poll` (100% of one CPU core) whenever a trailing `CursorLeft` or
/// `Focused(false)` event schedules a repaint. Parking off-screen lets `WM_PAINT` complete one
/// empty 1x1 frame and immediately return to `ControlFlow::Wait` (0% CPU, 0% GPU).
pub fn win32_hide_flyout(window_title: &str) {
    if let Some(hwnd) = find_flyout_hwnd(window_title) {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                -32000,
                -32000,
                1,
                1,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }
}

pub fn win32_close_flyout(window_title: &str) {
    if let Some(hwnd) = find_flyout_hwnd(window_title) {
        unsafe {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

impl AppTray {
    pub fn create(
        window_title: String,
        ctx: egui::Context,
        window_visible: Arc<AtomicBool>,
        last_focus_hide: Arc<Mutex<Option<Instant>>>,
        quit_requested: Arc<AtomicBool>,
        autostart_enabled: Arc<AtomicBool>,
        on_refresh: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let icon = build_sun_icon()?;

        let item_toggle = MenuItem::new("Parlaklık Panelini Aç / Gizle", true, None);
        let item_refresh = MenuItem::new("Ekranları Yenile", true, None);
        let item_autostart = CheckMenuItem::new(
            "Windows ile Başlat",
            true,
            autostart_enabled.load(Ordering::SeqCst),
            None,
        );
        let item_quit = MenuItem::new("Çıkış", true, None);

        let id_toggle = item_toggle.id().clone();
        let id_refresh = item_refresh.id().clone();
        let id_autostart = item_autostart.id().clone();
        let id_quit = item_quit.id().clone();

        let menu = Menu::new();
        let _ = menu.append(&item_toggle);
        let _ = menu.append(&item_refresh);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_autostart);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_quit);

        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Parlaklık Kontrolü (LumaControl)")
            .with_icon(icon)
            .build()
            .map_err(|e| format!("Sistem tepsisi ikonu oluşturulamadı: {e}"))?;

        let pending_actions: Arc<Mutex<Vec<TrayAction>>> = Arc::new(Mutex::new(Vec::new()));

        // Shared toggle helper using direct Win32 ShowWindow so hidden eframe windows ALWAYS wake up!
        let trigger_toggle = |title: &str,
                              queue: &Arc<Mutex<Vec<TrayAction>>>,
                              ctx_cb: &egui::Context,
                              vis_cb: &Arc<AtomicBool>,
                              hide_ts: &Arc<Mutex<Option<Instant>>>| {
            // If window was just auto-hidden by clicking the tray icon itself (<300ms ago), keep it hidden
            if let Ok(mut guard) = hide_ts.lock() {
                if let Some(t) = *guard {
                    if t.elapsed() < Duration::from_millis(300) {
                        *guard = None;
                        return;
                    }
                }
            }

            if vis_cb.load(Ordering::SeqCst) {
                vis_cb.store(false, Ordering::SeqCst);
                if let Ok(mut q) = queue.lock() {
                    push_visibility_action(&mut q, TrayAction::HideWindow);
                }
                // Do NOT call request_repaint() after hiding: let the parked 1x1 window stay idle.
                win32_hide_flyout(title);
            } else {
                vis_cb.store(true, Ordering::SeqCst);
                if let Ok(mut q) = queue.lock() {
                    push_visibility_action(&mut q, TrayAction::ShowWindow);
                }
                win32_show_flyout(title);
                ctx_cb.request_repaint();
            }
        };

        // Left-click on tray icon
        {
            let queue = Arc::clone(&pending_actions);
            let ctx_cb = ctx.clone();
            let vis_cb = Arc::clone(&window_visible);
            let hide_ts = Arc::clone(&last_focus_hide);
            let title = window_title.clone();

            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    trigger_toggle(&title, &queue, &ctx_cb, &vis_cb, &hide_ts);
                }
            }));
        }

        // Right-click menu handler
        {
            let queue = Arc::clone(&pending_actions);
            let ctx_cb = ctx.clone();
            let vis_cb = Arc::clone(&window_visible);
            let hide_ts = Arc::clone(&last_focus_hide);
            let quit_cb = Arc::clone(&quit_requested);
            let auto_cb = Arc::clone(&autostart_enabled);
            let title = window_title;

            MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
                if event.id == id_toggle {
                    trigger_toggle(&title, &queue, &ctx_cb, &vis_cb, &hide_ts);
                } else if event.id == id_refresh {
                    // Trigger the background worker directly so Refresh works even while hidden
                    // without waking the paused UI loop or double-refreshing on next open.
                    on_refresh();
                    if vis_cb.load(Ordering::SeqCst) {
                        ctx_cb.request_repaint();
                    }
                } else if event.id == id_autostart {
                    if vis_cb.load(Ordering::SeqCst) {
                        if let Ok(mut q) = queue.lock() {
                            q.push(TrayAction::ToggleAutostart);
                        }
                        ctx_cb.request_repaint();
                    } else {
                        // Apply immediately while hidden without scheduling a hidden-window repaint
                        let next = !auto_cb.load(Ordering::SeqCst);
                        if config::set_autostart_enabled(next).is_ok() {
                            auto_cb.store(next, Ordering::SeqCst);
                        }
                    }
                } else if event.id == id_quit {
                    quit_cb.store(true, Ordering::SeqCst);
                    if let Ok(mut q) = queue.lock() {
                        q.push(TrayAction::Quit);
                    }
                    // Post real Win32 WM_CLOSE — works immediately even when the HWND is hidden!
                    win32_show_flyout(&title);
                    win32_close_flyout(&title);
                    ctx_cb.request_repaint();
                }
            }));
        }

        Ok(Self {
            _tray_icon: tray_icon,
            autostart_item: item_autostart,
            pending_actions,
        })
    }

    pub fn is_autostart_checked(&self) -> bool {
        self.autostart_item.is_checked()
    }

    pub fn set_autostart_checked(&self, checked: bool) {
        self.autostart_item.set_checked(checked);
    }

    pub fn drain_actions(&self) -> Vec<TrayAction> {
        if let Ok(mut q) = self.pending_actions.lock() {
            std::mem::take(&mut *q)
        } else {
            Vec::new()
        }
    }
}

impl Drop for AppTray {
    fn drop(&mut self) {
        TrayIconEvent::set_event_handler(Option::<fn(TrayIconEvent)>::None);
        MenuEvent::set_event_handler(Option::<fn(MenuEvent)>::None);
    }
}

/// Crisp 32x32 white/light-silver sun icon designed to match Windows 11 system tray icons.
fn build_sun_icon() -> Result<Icon, String> {
    const SIZE: usize = 32;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];
    let center = (SIZE as f32 - 1.0) / 2.0;

    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let angle = dy.atan2(dx);

            let mut alpha = 0.0f32;
            if (4.2..=6.6).contains(&dist) {
                let outer = ((6.8 - dist) / 0.6).clamp(0.0, 1.0);
                let inner = ((dist - 4.0) / 0.6).clamp(0.0, 1.0);
                alpha = alpha.max(outer * inner);
            }

            if (9.2..=13.8).contains(&dist) {
                let sector = (angle * 4.0 / std::f32::consts::PI).round();
                let ray_angle = sector * std::f32::consts::PI / 4.0;
                let ang_diff = (angle - ray_angle).abs();
                let perp = dist * ang_diff;
                if perp <= 1.15 {
                    let edge = ((1.35 - perp) / 0.45).clamp(0.0, 1.0);
                    let tip = ((14.2 - dist) / 0.9).clamp(0.0, 1.0);
                    let inner = ((dist - 8.9) / 0.8).clamp(0.0, 1.0);
                    alpha = alpha.max(edge * tip * inner);
                }
            }

            if alpha > 0.01 {
                let idx = (y * SIZE + x) * 4;
                rgba[idx] = 244;
                rgba[idx + 1] = 246;
                rgba[idx + 2] = 250;
                rgba[idx + 3] = (alpha * 255.0).round() as u8;
            }
        }
    }

    Icon::from_rgba(rgba, SIZE as u32, SIZE as u32).map_err(|e| format!("İkon oluşturulamadı: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_visibility_action_drops_superseded_hide_before_show() {
        let mut queue = vec![TrayAction::ToggleAutostart];
        push_visibility_action(&mut queue, TrayAction::HideWindow);
        assert_eq!(
            queue,
            vec![TrayAction::ToggleAutostart, TrayAction::HideWindow]
        );

        push_visibility_action(&mut queue, TrayAction::ShowWindow);
        assert_eq!(
            queue,
            vec![TrayAction::ToggleAutostart, TrayAction::ShowWindow]
        );

        push_visibility_action(&mut queue, TrayAction::HideWindow);
        assert_eq!(
            queue,
            vec![TrayAction::ToggleAutostart, TrayAction::HideWindow]
        );
    }
}
