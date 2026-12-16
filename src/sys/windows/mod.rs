//! Windows backend: layered overlay window, WinEvent hooks, notification-area icon and a GDI settings window.

mod autostart;
mod http;
mod monitors;
mod overlay;
mod self_update;
mod settings_ui;
mod tracker;
mod tray;

pub use http::http_get;

use crate::app::AppState;
use crate::geometry::{Monitor, WinRect, WindowInfo};
use crate::sys::{Backend, ScreenBounds, WindowId, DEFAULT_REFRESH_RATE};
use ::windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use ::windows::Win32::Graphics::Dwm::{
    DwmFlush, DwmGetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWM_WINDOW_CORNER_PREFERENCE,
};
use ::windows::Win32::Graphics::Gdi::{
    EnumDisplaySettingsW, MonitorFromPoint, DEVMODEW, ENUM_CURRENT_SETTINGS,
    MONITOR_DEFAULTTOPRIMARY,
};
use ::windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use ::windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_NORMAL,
};
use ::windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, PostMessageW, SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, WM_CLOSE,
};
use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub struct WindowsBackend {
    state: Arc<AppState>,
    overlay: overlay::Overlay,
    tray_thread: Option<JoinHandle<()>>,
    high_priority: bool,
    /// Last visibility applied to the overlay, `None` before the first call.
    overlay_visible: Option<bool>,
    /// When the overlay last checked that no other window covers it.
    top_checked: Instant,
    /// Whether the system rounds window corners (Windows 11).
    rounded_corners: bool,
}

/// Radius (px at 100% scaling) of Windows 11's rounded window corners.
const WINDOW_CORNER_RADIUS: f32 = 8.0;

/// How often the overlay checks that it is still above all other windows.
const TOP_CHECK_INTERVAL: Duration = Duration::from_millis(250);

impl WindowsBackend {
    /// Puts the overlay back on top of the z-order (Windows sometimes demotes it, see `TOP_CHECK_INTERVAL`). The
    /// settings window is not brought forward with it: the user may have opened something over it, such as the
    /// notification area's overflow. Snow is kept off it in `present` instead.
    fn raise_overlay(&self) {
        unsafe {
            let _ = SetWindowPos(
                self.overlay.hwnd(),
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }
}

impl Backend for WindowsBackend {
    fn start(state: Arc<AppState>) -> Self {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = timeBeginPeriod(1);
        }
        tracker::init();
        // Off the main thread: deleting files must not delay the first frame.
        std::thread::spawn(self_update::remove_old_downloads);
        let tray_thread = Some(tray::spawn_tray_thread(state.clone()));
        let overlay = overlay::Overlay::new();
        // Only Windows 11 knows the corner preference attribute; Windows 10 draws square corners.
        let mut preference = DWM_WINDOW_CORNER_PREFERENCE::default();
        // SAFETY: the overlay window is alive and the buffer is a DWM_WINDOW_CORNER_PREFERENCE of the size passed.
        let rounded_corners = unsafe {
            DwmGetWindowAttribute(
                overlay.hwnd(),
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &mut preference as *mut _ as *mut c_void,
                std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            )
            .is_ok()
        };
        Self {
            state,
            overlay,
            tray_thread,
            high_priority: false,
            overlay_visible: None,
            top_checked: Instant::now(),
            rounded_corners,
        }
    }

    fn bounds(&self) -> ScreenBounds {
        self.overlay.bounds()
    }

    fn update_bounds(&mut self) -> bool {
        self.overlay.update_bounds()
    }

    fn monitors(&self) -> Vec<Monitor> {
        monitors::monitors(self.overlay.bounds())
    }

    fn pixmap_mut(&mut self) -> tiny_skia::PixmapMut<'_> {
        self.overlay.pixmap_mut()
    }

    fn present(&mut self) {
        // The overlay lies above the settings window: leave its area clear, so no snow is drawn over it.
        if let Some(rect) = settings_ui::visible_rect() {
            self.overlay.clear_screen_rect(rect);
        }
        self.overlay.present();
    }

    fn present_region(&mut self, area: Option<(i32, i32, i32, i32)>) -> bool {
        // With the settings window open the whole frame goes, so its cleared area follows it wherever it moves.
        if let Some(rect) = settings_ui::visible_rect() {
            self.overlay.clear_screen_rect(rect);
            self.overlay.present_area(None)
        } else if area.is_some() {
            self.overlay.present_area(area)
        } else {
            true
        }
    }

    fn pump_events(&mut self) -> bool {
        self.overlay.pump_messages()
    }

    fn set_overlay_visible(&mut self, visible: bool) {
        if self.overlay_visible == Some(visible) {
            if visible && self.top_checked.elapsed() >= TOP_CHECK_INTERVAL {
                self.top_checked = Instant::now();
                if tracker::covered_by_other_window(self.overlay.hwnd()) {
                    self.raise_overlay();
                }
            }
            return;
        }
        self.overlay_visible = Some(visible);
        if visible {
            // A full-screen app may have taken the top of the topmost band while the overlay was hidden.
            self.raise_overlay();
        } else {
            unsafe {
                let _ = ShowWindow(self.overlay.hwnd(), SW_HIDE);
            }
        }
    }

    fn snapshot(&self) -> Vec<WindowInfo> {
        tracker::snapshot(HWND::default())
    }

    fn refresh_rects(&self, windows: &mut Vec<WindowInfo>) -> bool {
        tracker::refresh_rects(windows)
    }

    fn read_rect(&self, id: WindowId) -> Option<WinRect> {
        tracker::read_rect(id)
    }

    fn is_dirty(&self) -> bool {
        tracker::is_dirty()
    }

    fn reset_dirty(&self) {
        tracker::reset_dirty();
    }

    fn take_minimized(&self) -> Vec<WindowId> {
        tracker::take_minimized()
    }

    fn moving_window(&self) -> Option<WindowId> {
        match tracker::get_moving_hwnd() {
            0 => None,
            id => Some(id),
        }
    }

    fn fullscreen_active(&self) -> bool {
        tracker::fullscreen_active()
    }

    fn cursor_pos(&self) -> (i32, i32) {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        (pt.x, pt.y)
    }

    fn set_high_priority(&mut self, on: bool) {
        if on == self.high_priority {
            return;
        }
        self.high_priority = on;
        let level = if on {
            THREAD_PRIORITY_ABOVE_NORMAL
        } else {
            THREAD_PRIORITY_NORMAL
        };
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), level);
        }
    }

    fn wait_vsync(&mut self) -> bool {
        unsafe { DwmFlush().is_ok() }
    }

    fn corner_radius(&self) -> f32 {
        if !self.rounded_corners {
            return 0.0;
        }
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        // SAFETY: the primary monitor always exists; the out pointers are valid u32s.
        let ok = unsafe {
            let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
        };
        let scale = if ok { dpi_x as f32 / 96.0 } else { 1.0 };
        WINDOW_CORNER_RADIUS * scale
    }

    fn refresh_rate(&self) -> u32 {
        let mut mode = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        // SAFETY: `mode` is a valid DEVMODEW with dmSize set; a null device name means the primary display.
        let ok = unsafe {
            EnumDisplaySettingsW(
                ::windows::core::PCWSTR::null(),
                ENUM_CURRENT_SETTINGS,
                &mut mode,
            )
        };
        match mode.dmDisplayFrequency {
            // 0 and 1 mean "hardware default".
            hz if ok.as_bool() && hz > 1 => hz,
            _ => DEFAULT_REFRESH_RATE,
        }
    }

    fn dump_windows(&self) -> String {
        tracker::dump_all(tracker::get_overlay_hwnd())
    }
}

impl Drop for WindowsBackend {
    fn drop(&mut self) {
        if self.high_priority {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL);
            }
        }

        // Ask the tray thread to close its message window and wait for it.
        self.state.quit.store(true, Ordering::Relaxed);
        // Only our own tray window: looking one up by class could find another Snowfall's (a `--dump` run next to
        // the app) and end it. A tray thread still starting is given a moment to publish its window.
        if let Some(handle) = self.tray_thread.take() {
            let started = std::time::Instant::now();
            while tray::TRAY_HWND.load(Ordering::Acquire) == 0
                && !handle.is_finished()
                && started.elapsed() < Duration::from_secs(2)
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            let tray_hwnd = HWND(tray::TRAY_HWND.load(Ordering::Acquire) as *mut c_void);
            if !tray_hwnd.is_invalid() {
                let _ = unsafe { PostMessageW(tray_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
                let _ = handle.join();
            } else if handle.is_finished() {
                let _ = handle.join();
            }
        }

        unsafe {
            let _ = timeEndPeriod(1);
        }
    }
}
