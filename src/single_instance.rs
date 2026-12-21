//! Single-instance guard: a named mutex prevents duplicate processes / tray icons, and a named
//! auto-reset event lets a second launch ask the running instance to open its flyout.

use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
    INFINITE,
};

const MUTEX_NAME: &str = "Local\\LumaControl_SingleInstance_Mutex";
const SHOW_EVENT_NAME: &str = "Local\\LumaControl_ShowFlyout_Event";
const WAIT_OBJECT_0: u32 = 0;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub struct ShowListenerStarter {
    event_raw: isize,
    stop: Arc<AtomicBool>,
    listener: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl ShowListenerStarter {
    /// Spawns the background thread that waits for show requests from second launches.
    pub fn spawn(self, window_title: String, ctx: egui::Context, show_requested: Arc<AtomicBool>) {
        if self.event_raw == 0 {
            return;
        }
        let event_raw = self.event_raw;
        let stop = Arc::clone(&self.stop);
        if let Ok(handle) = std::thread::Builder::new()
            .name("show-listener".to_string())
            .spawn(move || {
                run_event_wait_loop(event_raw, stop, || {
                    show_requested.store(true, Ordering::SeqCst);
                    // The window may be hidden (eframe paused): wake it through Win32 directly
                    crate::tray::win32_show_flyout(&window_title);
                    ctx.request_repaint();
                });
            })
        {
            *self
                .listener
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
            // Re-signal if Drop raced with spawning before the handle was stored
            if self.stop.load(Ordering::SeqCst) {
                unsafe {
                    let _ = SetEvent(HANDLE(event_raw as *mut _));
                }
            }
        }
    }
}

fn run_event_wait_loop(event_raw: isize, stop: Arc<AtomicBool>, mut on_signal: impl FnMut()) {
    let ev = HANDLE(event_raw as *mut _);
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let r = unsafe { WaitForSingleObject(ev, INFINITE) };
        if stop.load(Ordering::SeqCst) || r.0 != WAIT_OBJECT_0 {
            break;
        }
        on_signal();
    }
}

pub struct SingleInstance {
    mutex: HANDLE,
    show_event: HANDLE,
    stop: Arc<AtomicBool>,
    listener: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl SingleInstance {
    /// Returns `None` if another instance already owns the mutex.
    pub fn acquire() -> Option<Self> {
        let mutex_name = wide(MUTEX_NAME);
        let event_name = wide(SHOW_EVENT_NAME);
        unsafe {
            let mutex = CreateMutexW(None, true, PCWSTR(mutex_name.as_ptr())).ok()?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(mutex);
                return None;
            }
            // Auto-reset, initially non-signaled
            let show_event =
                CreateEventW(None, false, false, PCWSTR(event_name.as_ptr())).unwrap_or_default();
            Some(Self {
                mutex,
                show_event,
                stop: Arc::new(AtomicBool::new(false)),
                listener: Arc::new(Mutex::new(None)),
            })
        }
    }

    pub fn show_listener_starter(&self) -> ShowListenerStarter {
        ShowListenerStarter {
            event_raw: self.show_event.0 as isize,
            stop: Arc::clone(&self.stop),
            listener: Arc::clone(&self.listener),
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // 1. Signal stop flag and wake the listener thread before joining
        self.stop.store(true, Ordering::SeqCst);
        unsafe {
            if !self.show_event.is_invalid() {
                let _ = SetEvent(self.show_event);
            }
        }
        // 2. Take handle without holding the mutex across join()
        let handle = self
            .listener
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(h) = handle {
            let _ = h.join();
        }
        // 3. Only close Windows handles after the listener thread has exited
        unsafe {
            if !self.show_event.is_invalid() {
                let _ = CloseHandle(self.show_event);
            }
            if !self.mutex.is_invalid() {
                let _ = CloseHandle(self.mutex);
            }
        }
    }
}

/// Called by a second launch: asks the running instance to show its flyout.
pub fn signal_existing_instance() {
    let event_name = wide(SHOW_EVENT_NAME);
    unsafe {
        if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(event_name.as_ptr())) {
            let _ = SetEvent(ev);
            let _ = CloseHandle(ev);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    #[test]
    fn event_wait_loop_wakes_on_signal_and_stops_cleanly() {
        let ev = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.unwrap();
        let ev_raw = ev.0 as isize;
        let stop = Arc::new(AtomicBool::new(false));
        let count = Arc::new(AtomicUsize::new(0));

        let stop_t = Arc::clone(&stop);
        let count_t = Arc::clone(&count);
        let handle = std::thread::spawn(move || {
            run_event_wait_loop(ev_raw, stop_t, || {
                count_t.fetch_add(1, Ordering::SeqCst);
            });
        });

        unsafe {
            SetEvent(ev).unwrap();
        }
        // Give the listener thread a moment to process the first signal
        for _ in 0..50 {
            if count.load(Ordering::SeqCst) >= 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);

        // Shut down cleanly: set stop, wake wait, join, then close handle
        stop.store(true, Ordering::SeqCst);
        unsafe {
            SetEvent(ev).unwrap();
        }
        handle.join().expect("listener thread should exit cleanly");
        unsafe {
            CloseHandle(ev).unwrap();
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }
}
