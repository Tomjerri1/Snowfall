//! X11 backend: ARGB override-redirect overlay, EWMH window tracking and an XGrabKey hotkey.
//!
//! Requirements: an X server (or XWayland) with RandR and SHAPE, a compositing window manager so the
//! overlay can be transparent, and an EWMH-compliant window manager (`_NET_CLIENT_LIST_STACKING`).
//! Only X11 clients are tracked: native Wayland windows are invisible to this backend.
//!
//! The tray icon (StatusNotifierItem over D-Bus) carries all settings in its menu; `Ctrl+Alt+Q` quits.

mod conn;
mod monitors;
mod overlay;
mod settings_window;
mod shm;
mod tracker;
mod tray;

use crate::app::AppState;
use crate::geometry::{Monitor, WinRect, WindowInfo};
use crate::sys::{Backend, ScreenBounds, WindowId};
use conn::Conn;
use overlay::Overlay;
use settings_window::SettingsWindow;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracker::Tracker;
use tray::SnowTray;
use x11rb::connection::Connection;
use x11rb::protocol::present::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{ConnectionExt as _, GrabMode, Keycode, ModMask, Window};
use x11rb::protocol::Event;

/// How often the overlay checks that it is still above all other windows.
const TOP_CHECK_INTERVAL: Duration = Duration::from_millis(250);
/// Keysym of the lowercase `q`; the uppercase one is 0x51.
const KEYSYM_Q: u32 = 0x71;
const KEYSYM_UPPER_Q: u32 = 0x51;
const MONITOR_CACHE: Duration = Duration::from_secs(1);
/// The longest wait for a refresh before giving up on it for this frame.
const VSYNC_TIMEOUT: Duration = Duration::from_millis(50);
/// After this many waits in a row that ran out, the server is not reporting refreshes (some drivers, VNC, virtual
/// machines): frames are paced by sleeping for `VSYNC_BACKOFF`, then Present is tried again.
const VSYNC_MISSES: u32 = 3;
const VSYNC_BACKOFF: Duration = Duration::from_secs(10);

/// Waiting for display refreshes through the Present extension.
struct Vsync {
    serial: u32,
    /// Waits in a row that ran out, and until when Present is left alone after too many.
    misses: u32,
    resting_until: Option<Instant>,
}

/// Subscribes to the overlay's Present completion events, if the server has the extension.
fn present_vsync(c: &Conn, window: Window) -> Option<Vsync> {
    c.conn.present_query_version(1, 0).ok()?.reply().ok()?;
    let eid = c.conn.generate_id().ok()?;
    c.conn
        .present_select_input(eid, window, present::EventMask::COMPLETE_NOTIFY)
        .ok()?
        .check()
        .ok()?;
    Some(Vsync {
        serial: 0,
        misses: 0,
        resting_until: None,
    })
}

pub struct X11Backend {
    c: Arc<Conn>,
    overlay: Overlay,
    tracker: Tracker,
    /// When the overlay last checked that no other window covers it.
    top_checked: Instant,
    quit_keycode: Option<Keycode>,
    quit: bool,
    tray: Option<ksni::blocking::Handle<SnowTray>>,
    state: Arc<AppState>,
    /// Created the first time it is opened.
    settings: Option<SettingsWindow>,
    monitors: Mutex<Option<(Instant, Vec<Monitor>)>>,
    /// `None` if the X server has no Present extension: frames are then paced by sleeping.
    vsync: Option<Vsync>,
}

fn fatal(message: String) -> ! {
    eprintln!("snowfall: {message}");
    std::process::exit(1);
}

fn keycode_for(c: &Conn, keysyms: &[u32]) -> Option<Keycode> {
    let setup = c.conn.setup();
    let (min, max) = (setup.min_keycode, setup.max_keycode);
    let mapping = c
        .conn
        .get_keyboard_mapping(min, max - min + 1)
        .ok()?
        .reply()
        .ok()?;
    let per_key = mapping.keysyms_per_keycode as usize;
    if per_key == 0 {
        return None;
    }
    let index = mapping
        .keysyms
        .chunks(per_key)
        .position(|syms| syms.iter().any(|s| keysyms.contains(s)))?;
    Some(min + index as u8)
}

/// Grabs Ctrl+Alt+<keycode> on the root window, also with Caps Lock and Num Lock active.
fn grab_ctrl_alt(c: &Conn, keycode: Keycode) {
    const CONTROL: u16 = 0x04;
    const ALT: u16 = 0x08; // Mod1
    const CAPS_LOCK: u16 = 0x02;
    const NUM_LOCK: u16 = 0x10; // Mod2

    for extra in [0, CAPS_LOCK, NUM_LOCK, CAPS_LOCK | NUM_LOCK] {
        let modifiers = ModMask::from(CONTROL | ALT | extra);
        let _ = c.conn.grab_key(
            true,
            c.root,
            modifiers,
            keycode,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
        );
    }
    let _ = c.conn.flush();
}

impl X11Backend {
    /// Waits until the X server has finished reading the shared buffer; it announces that with an event.
    fn wait_for_shm(&mut self) {
        while self.overlay.shm_pending() {
            match self.c.conn.wait_for_event() {
                Ok(event) => self.handle_event(event),
                Err(_) => self.overlay.shm_completed(), // connection lost: nothing left to wait for
            }
        }
    }

    fn handle_event(&mut self, event: Event) {
        if let Some(settings) = &mut self.settings {
            if settings.handle_event(&self.state, &event) {
                return;
            }
        }
        match event {
            Event::KeyPress(ev) if Some(ev.detail) == self.quit_keycode => self.quit = true,
            Event::ShmCompletion(_) => self.overlay.shm_completed(),
            event => self.tracker.on_event(&event),
        }
    }
}

impl Backend for X11Backend {
    fn start(state: Arc<AppState>) -> Self {
        // A newly downloaded AppImage keeps login starting it, not the image it replaced.
        crate::sys::unix_autostart::follow_appimage();
        let c = Conn::connect().unwrap_or_else(|e| fatal(e));
        let overlay = Overlay::new(c.clone()).unwrap_or_else(|e| fatal(e));
        let tracker = Tracker::new(c.clone(), overlay.window()).unwrap_or_else(|e| fatal(e));
        let vsync = present_vsync(&c, overlay.window());

        let quit_keycode = keycode_for(&c, &[KEYSYM_Q, KEYSYM_UPPER_Q]);
        match quit_keycode {
            Some(keycode) => grab_ctrl_alt(&c, keycode),
            None => eprintln!("snowfall: no key for Q found, the Ctrl+Alt+Q hotkey is disabled"),
        }

        let tray = tray::spawn(state.clone());

        Self {
            c,
            overlay,
            tracker,
            top_checked: Instant::now(),
            quit_keycode,
            quit: false,
            tray,
            state,
            settings: None,
            monitors: Mutex::new(None),
            vsync,
        }
    }

    fn bounds(&self) -> ScreenBounds {
        self.overlay.bounds()
    }

    fn corner_radius(&self) -> f32 {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let scale = ["GDK_SCALE", "QT_SCALE_FACTOR"]
            .iter()
            .find_map(|name| std::env::var(name).ok()?.trim().parse::<f32>().ok())
            .unwrap_or(1.0);
        crate::sys::linux_corner_radius(&desktop, scale)
    }

    fn monitors(&self) -> Vec<Monitor> {
        let mut cache = self.monitors.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, list)) = cache.as_ref() {
            if at.elapsed() < MONITOR_CACHE {
                return list.clone();
            }
        }
        let list = monitors::monitors(&self.c);
        *cache = Some((Instant::now(), list.clone()));
        list
    }

    fn update_bounds(&mut self) -> bool {
        // The old shared buffer is detached when it is replaced, so the server must be done reading it.
        self.wait_for_shm();
        if !self.overlay.update_bounds() {
            return false;
        }
        // The monitors changed along with the screen.
        *self.monitors.lock().unwrap_or_else(|e| e.into_inner()) = None;
        true
    }

    fn pixmap_mut(&mut self) -> tiny_skia::PixmapMut<'_> {
        self.wait_for_shm();
        self.overlay.pixmap_mut()
    }

    fn present(&mut self) {
        // The overlay lies above the settings window: no snow is drawn over it.
        if let Some(rect) = self.settings.as_mut().and_then(|s| s.screen_rect()) {
            self.overlay.clear_rect(rect);
        }
        self.overlay.present();
    }

    fn present_region(&mut self, area: Option<(i32, i32, i32, i32)>) -> bool {
        // With the settings window open the whole frame goes, so its cleared area follows it wherever it moves.
        if let Some(rect) = self.settings.as_mut().and_then(|s| s.screen_rect()) {
            self.overlay.clear_rect(rect);
            self.overlay.present_area(None)
        } else if area.is_some() {
            self.overlay.present_area(area)
        } else {
            true
        }
    }

    fn pump_events(&mut self) -> bool {
        loop {
            match self.c.conn.poll_for_event() {
                Ok(Some(event)) => self.handle_event(event),
                Ok(None) => break,
                // The connection to the X server is gone.
                Err(_) => return false,
            }
        }
        if self
            .state
            .settings_toggle
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            if self.settings.is_none() {
                let monitors = self.monitors();
                match SettingsWindow::new(self.c.clone(), &monitors) {
                    Ok(window) => {
                        self.tracker.ignore_settings_window(window.window());
                        self.settings = Some(window);
                    }
                    Err(e) => eprintln!("snowfall: cannot open the settings window: {e}"),
                }
            }
            let monitors = self.monitors();
            if let Some(settings) = &mut self.settings {
                settings.toggle(&monitors);
            }
        }
        if let Some(settings) = &mut self.settings {
            settings.tick(&self.state);
        }
        !self.quit
    }

    fn set_overlay_visible(&mut self, visible: bool) {
        self.overlay.set_visible(visible);
        // Like on Windows: a window mapped or raised later may end up above the overlay, hiding the snow; check the
        // stacking order a few times a second and put the overlay back on top.
        if visible && self.top_checked.elapsed() >= TOP_CHECK_INTERVAL {
            self.top_checked = Instant::now();
            let topmost = self
                .c
                .conn
                .query_tree(self.c.root)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .and_then(|tree| tree.children.last().copied());
            if topmost.is_some_and(|top| top != self.overlay.window()) {
                self.overlay.raise();
                let _ = self.c.conn.flush();
            }
        }
    }

    fn snapshot(&self) -> Vec<WindowInfo> {
        // Window managers may raise a freshly mapped window above the overlay, so restack it on every refresh.
        self.overlay.raise();
        let _ = self.c.conn.flush();
        self.tracker.snapshot()
    }

    fn refresh_rects(&self, windows: &mut Vec<WindowInfo>) -> bool {
        self.tracker.refresh_rects(windows)
    }

    fn read_rect(&self, id: WindowId) -> Option<WinRect> {
        self.tracker.read_rect(id)
    }

    fn is_dirty(&self) -> bool {
        self.tracker.is_dirty()
    }

    fn reset_dirty(&self) {
        self.tracker.reset_dirty();
    }

    fn take_minimized(&self) -> Vec<WindowId> {
        self.tracker.take_minimized()
    }

    fn moving_window(&self) -> Option<WindowId> {
        self.tracker.moving_window()
    }

    fn fullscreen_active(&self) -> bool {
        self.tracker.fullscreen_active()
    }

    fn cursor_pos(&self) -> (i32, i32) {
        self.c
            .conn
            .query_pointer(self.c.root)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map_or((0, 0), |reply| (reply.root_x as i32, reply.root_y as i32))
    }

    fn set_high_priority(&mut self, _on: bool) {}

    fn wait_vsync(&mut self) -> bool {
        // Asks the X server (Present extension) to report the next refresh of the overlay's monitor, and waits for
        // that. Other events that come in meanwhile are handled as usual.
        let Some(vsync) = &mut self.vsync else {
            return false;
        };
        // Each wait that runs out costs the frame `VSYNC_TIMEOUT`: after a few, pace by sleeping for a while.
        if vsync
            .resting_until
            .is_some_and(|until| Instant::now() < until)
        {
            return false;
        }
        vsync.serial = vsync.serial.wrapping_add(1);
        let serial = vsync.serial;
        if self
            .c
            .conn
            .present_notify_msc(self.overlay.window(), serial, 0, 1, 0)
            .is_err()
            || self.c.conn.flush().is_err()
        {
            return false;
        }
        // Never hangs: a refresh is 4-50 ms apart; if none is reported in time, the caller paces by sleeping.
        let deadline = Instant::now() + VSYNC_TIMEOUT;
        while Instant::now() < deadline {
            match self.c.conn.poll_for_event() {
                Ok(Some(Event::PresentCompleteNotify(ev))) if ev.serial == serial => {
                    if let Some(vsync) = &mut self.vsync {
                        vsync.misses = 0;
                        vsync.resting_until = None;
                    }
                    return true;
                }
                Ok(Some(event)) => self.handle_event(event),
                Ok(None) => std::thread::sleep(Duration::from_micros(500)),
                Err(_) => return false,
            }
        }
        if let Some(vsync) = &mut self.vsync {
            vsync.misses += 1;
            if vsync.misses >= VSYNC_MISSES {
                vsync.misses = 0;
                vsync.resting_until = Some(Instant::now() + VSYNC_BACKOFF);
            }
        }
        false
    }

    fn dump_windows(&self) -> String {
        self.tracker.dump(&self.monitors())
    }
}

impl Drop for X11Backend {
    fn drop(&mut self) {
        if let Some(tray) = self.tray.take() {
            tray.shutdown().wait();
        }
    }
}
