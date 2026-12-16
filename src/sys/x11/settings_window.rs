//! The settings window on Linux: an ordinary X11 window that shows `SettingsView`'s pixels and passes it the mouse.
//! It lives on the frame loop's connection and thread, like the overlay; the tray only asks for it
//! (`AppState::settings_toggle`).

use super::conn::Conn;
use crate::app::AppState;
use crate::geometry::Monitor;
use crate::settings_view::{to_bgra, Actions, Fonts, SettingsView, CLIENT_HEIGHT, CLIENT_WIDTH};
use crate::tile_icons::animation_time;
use std::sync::Arc;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::xproto::{
    AtomEnum, ColormapAlloc, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux,
    EventMask, Gcontext, PropMode, StackMode, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

/// How often the open window is redrawn anyway, for changes made elsewhere (tray, update check, autostart).
const REFRESH: Duration = Duration::from_millis(250);
/// How often it is redrawn while the tiles' snowfall runs (15 frames a second).
const ANIMATION: Duration = Duration::from_millis(66);
/// How often the window's place on screen is re-read, for keeping the snow off it.
const PLACE: Duration = Duration::from_millis(250);

fn linux_actions() -> Actions {
    Actions {
        autostart: crate::sys::unix_autostart::is_enabled,
        set_autostart: crate::sys::unix_autostart::set_enabled,
        start_update: crate::sys::unix_update::start,
        open_url: |url| {
            std::process::Command::new("xdg-open")
                .arg(url)
                .spawn()
                .is_ok()
        },
    }
}

/// The desktop's scale: `Xft.dpi` from the X resources (GNOME, KDE and others set it), else `GDK_SCALE`, else 1.
fn desktop_scale(c: &Conn) -> f32 {
    let resources = c
        .conn
        .get_property(
            false,
            c.root,
            AtomEnum::RESOURCE_MANAGER,
            AtomEnum::STRING,
            0,
            1 << 16,
        )
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| String::from_utf8_lossy(&reply.value).into_owned())
        .unwrap_or_default();
    let dpi = resources.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "Xft.dpi")
            .then(|| value.trim().parse::<f32>().ok())
            .flatten()
            .filter(|dpi| dpi.is_finite() && *dpi > 0.0)
    });
    let scale = dpi.map(|dpi| dpi / 96.0).or_else(|| {
        std::env::var("GDK_SCALE")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|scale| scale.is_finite())
    });
    scale.unwrap_or(1.0).clamp(1.0, 4.0)
}

/// Where the window's client area starts on the root window, and its frame extents (left, right, top, bottom).
type Place = ((i32, i32), (i32, i32, i32, i32));

/// The largest scale at which the window fits `work`'s work area with room for a frame (24 px across, 60 px down).
/// Never below a quarter of the layout's size: on a tinier screen part of it is cut off rather than unreadable.
fn fit_scale(work: Option<&Monitor>) -> f32 {
    let Some(m) = work else {
        return f32::MAX;
    };
    let across = (m.right - m.left - 24) as f32 / CLIENT_WIDTH as f32;
    let down = (m.work_bottom - m.work_top - 60) as f32 / CLIENT_HEIGHT as f32;
    across.min(down).max(0.25)
}

pub struct SettingsWindow {
    c: Arc<Conn>,
    window: Window,
    gc: Gcontext,
    depth: u8,
    view: SettingsView,
    actions: Actions,
    scale: f32,
    /// The primary monitor when the window was last opened: it limits the window's size and places it.
    work: Option<Monitor>,
    width: u16,
    height: u16,
    visible: bool,
    dirty: bool,
    drawn: Instant,
    /// The window's client area on the root window and its frame extents (left, right, top, bottom), and when they
    /// were read.
    place: Option<Place>,
    placed: Instant,
}

impl SettingsWindow {
    /// Creates the window, hidden, sized for the desktop's scale but never larger than the primary monitor's work
    /// area (with room for the window manager's frame), so every control stays on screen.
    pub fn new(c: Arc<Conn>, monitors: &[Monitor]) -> Result<Self, String> {
        let a = &c.atoms;
        let screen = c.screen();
        let work = monitors.first().copied();
        let scale = desktop_scale(&c).min(fit_scale(work.as_ref()));
        let err = |e: x11rb::errors::ConnectionError| e.to_string();
        // The pixels are uploaded 4 bytes each, which a 24 or 32 bit root takes as is. Other roots (16 bit, as some
        // VNC servers have) get a window with the 32 bit ARGB visual the overlay uses, and its own colormap.
        let (depth, visual, colormap) = if matches!(screen.root_depth, 24 | 32) {
            (screen.root_depth, screen.root_visual, None)
        } else {
            let visual = super::overlay::argb_visual(&c).ok_or("no 32-bit visual")?;
            let colormap = c.conn.generate_id().map_err(|e| e.to_string())?;
            c.conn
                .create_colormap(ColormapAlloc::NONE, colormap, c.root, visual)
                .map_err(err)?;
            (32, visual, Some(colormap))
        };
        let width = (CLIENT_WIDTH as f32 * scale).round() as u16;
        let height = (CLIENT_HEIGHT as f32 * scale).round() as u16;

        let window = c.conn.generate_id().map_err(|e| e.to_string())?;
        c.conn
            .create_window(
                depth,
                window,
                c.root,
                0,
                0,
                width,
                height,
                0,
                WindowClass::INPUT_OUTPUT,
                visual,
                &CreateWindowAux::new()
                    .background_pixel(0x0024_2120)
                    .border_pixel(0)
                    .colormap(colormap)
                    .event_mask(
                        EventMask::EXPOSURE
                            | EventMask::BUTTON_PRESS
                            | EventMask::BUTTON_RELEASE
                            | EventMask::POINTER_MOTION
                            | EventMask::LEAVE_WINDOW
                            | EventMask::STRUCTURE_NOTIFY,
                    ),
            )
            .map_err(err)?;

        let title = b"Snowfall Settings";
        c.conn
            .change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                title,
            )
            .map_err(err)?;
        c.conn
            .change_property8(
                PropMode::REPLACE,
                window,
                a._NET_WM_NAME,
                a.UTF8_STRING,
                title,
            )
            .map_err(err)?;
        c.conn
            .change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                b"snowfall\0Snowfall\0",
            )
            .map_err(err)?;
        // The close button hides the window instead of destroying it.
        c.conn
            .change_property32(
                PropMode::REPLACE,
                window,
                a.WM_PROTOCOLS,
                AtomEnum::ATOM,
                &[a.WM_DELETE_WINDOW],
            )
            .map_err(err)?;
        // Like the Windows one: a small utility window that stays on top and is not in the taskbar.
        c.conn
            .change_property32(
                PropMode::REPLACE,
                window,
                a._NET_WM_WINDOW_TYPE,
                AtomEnum::ATOM,
                &[a._NET_WM_WINDOW_TYPE_UTILITY],
            )
            .map_err(err)?;
        c.conn
            .change_property32(
                PropMode::REPLACE,
                window,
                a._NET_WM_STATE,
                AtomEnum::ATOM,
                &[a._NET_WM_STATE_ABOVE, a._NET_WM_STATE_SKIP_TASKBAR],
            )
            .map_err(err)?;
        // A fixed size.
        let hints = WmSizeHints {
            min_size: Some((width.into(), height.into())),
            max_size: Some((width.into(), height.into())),
            ..WmSizeHints::new()
        };
        hints.set_normal_hints(&c.conn, window).map_err(err)?;

        let gc = c.conn.generate_id().map_err(|e| e.to_string())?;
        c.conn
            .create_gc(gc, window, &CreateGCAux::new())
            .map_err(err)?;
        c.conn.flush().map_err(err)?;

        Ok(Self {
            c,
            window,
            gc,
            depth,
            view: SettingsView::new(Fonts::load()),
            actions: linux_actions(),
            scale,
            work,
            width,
            height,
            visible: false,
            dirty: true,
            drawn: Instant::now(),
            place: None,
            placed: Instant::now(),
        })
    }

    pub fn window(&self) -> Window {
        self.window
    }

    /// Opens the window in the bottom-right corner of the primary monitor's work area, sized for it, or closes it.
    pub fn toggle(&mut self, monitors: &[Monitor]) {
        if self.visible {
            self.hide();
            return;
        }
        // The monitors may have changed since it was last open.
        self.work = monitors.first().copied();
        self.rescale();
        self.visible = true;
        self.dirty = true;
        self.place = None;
        let _ = self.c.conn.map_window(self.window);
        self.place_on_screen();
    }

    /// Puts the window in the bottom-right corner of the work area, leaving room for the window manager's frame.
    fn place_on_screen(&self) {
        if let Some(m) = &self.work {
            let x = m.right - i32::from(self.width) - 24;
            let y = m.work_bottom - i32::from(self.height) - 48;
            let _ = self.c.conn.configure_window(
                self.window,
                &ConfigureWindowAux::new()
                    .x(x.max(m.left))
                    .y(y.max(m.work_top))
                    .stack_mode(StackMode::ABOVE),
            );
        }
        let _ = self.c.conn.flush();
    }

    fn hide(&mut self) {
        self.visible = false;
        self.view.release();
        self.place = None;
        let _ = self.c.conn.unmap_window(self.window);
        let _ = self.c.conn.flush();
    }

    fn layout_point(&self, x: i16, y: i16) -> (i32, i32) {
        (
            (f32::from(x) / self.scale).round() as i32,
            (f32::from(y) / self.scale).round() as i32,
        )
    }

    /// Follows a change of the desktop's scale (`Xft.dpi`), which the desktop announces by rewriting the root
    /// window's X resources: resizes the window and redraws it.
    fn rescale(&mut self) {
        let scale = desktop_scale(&self.c).min(fit_scale(self.work.as_ref()));
        if (scale - self.scale).abs() < 0.01 {
            return;
        }
        self.scale = scale;
        self.width = (CLIENT_WIDTH as f32 * scale).round() as u16;
        self.height = (CLIENT_HEIGHT as f32 * scale).round() as u16;
        let (w, h) = (i32::from(self.width), i32::from(self.height));
        let hints = WmSizeHints {
            min_size: Some((w, h)),
            max_size: Some((w, h)),
            ..WmSizeHints::new()
        };
        let _ = hints.set_normal_hints(&self.c.conn, self.window);
        let _ = self.c.conn.configure_window(
            self.window,
            &ConfigureWindowAux::new()
                .width(u32::from(self.width))
                .height(u32::from(self.height)),
        );
        let _ = self.c.conn.flush();
        self.view.release();
        self.place = None;
        self.dirty = true;
        // Grown, it would reach past the bottom of the screen where it was.
        if self.visible {
            self.place_on_screen();
        }
    }

    /// Handles `event` if it is for this window. Returns whether it was.
    pub fn handle_event(&mut self, state: &Arc<AppState>, event: &Event) -> bool {
        let a = &self.c.atoms;
        if let Event::PropertyNotify(ev) = event {
            if ev.window == self.c.root && ev.atom == u32::from(AtomEnum::RESOURCE_MANAGER) {
                self.rescale();
            }
            // Other parts (the tracker) may want root property changes too.
            return false;
        }
        match event {
            Event::Expose(ev) if ev.window == self.window => self.dirty = true,
            Event::ButtonPress(ev) if ev.event == self.window && ev.detail == 1 => {
                let (x, y) = self.layout_point(ev.event_x, ev.event_y);
                self.dirty |= self.view.press(state, &self.actions, x, y);
            }
            // With the button down it drags a slider; either way it lights what the mouse is over.
            Event::MotionNotify(ev) if ev.event == self.window => {
                let (x, y) = self.layout_point(ev.event_x, ev.event_y);
                self.dirty |= self.view.drag(state, x);
                self.dirty |= self.view.hover(Some((x, y)));
            }
            Event::LeaveNotify(ev) if ev.event == self.window => {
                self.dirty |= self.view.hover(None);
            }
            Event::ButtonRelease(ev) if ev.event == self.window && ev.detail == 1 => {
                self.view.release();
                let (x, y) = self.layout_point(ev.event_x, ev.event_y);
                self.view.hover(Some((x, y)));
                self.dirty = true;
            }
            Event::ConfigureNotify(ev) if ev.window == self.window => self.place = None,
            // The window manager may hide it too (minimizing) and show it again.
            Event::UnmapNotify(ev) if ev.window == self.window => {
                self.visible = false;
                self.view.release();
                self.place = None;
            }
            Event::MapNotify(ev) if ev.window == self.window => {
                self.visible = true;
                self.dirty = true;
            }
            Event::ClientMessage(ev)
                if ev.window == self.window
                    && ev.type_ == a.WM_PROTOCOLS
                    && ev.data.as_data32()[0] == a.WM_DELETE_WINDOW =>
            {
                self.hide()
            }
            _ => return false,
        }
        true
    }

    /// Redraws the open window when something may have changed. Call every frame.
    pub fn tick(&mut self, state: &AppState) {
        if !self.visible {
            return;
        }
        let interval = if SettingsView::animating(state) {
            ANIMATION
        } else {
            REFRESH
        };
        if !self.dirty && self.drawn.elapsed() < interval {
            return;
        }
        self.dirty = false;
        self.drawn = Instant::now();
        let Some(pixmap) = self
            .view
            .render(state, &self.actions, self.scale, animation_time())
        else {
            return;
        };
        let (width, height) = (pixmap.width() as u16, pixmap.height() as u16);
        let pixels = to_bgra(pixmap);
        super::overlay::put_image_in_bands(
            &self.c,
            self.window,
            self.gc,
            width,
            height,
            self.depth,
            &pixels,
        );
    }

    /// The open window on the root window as (left, top, right, bottom), with the window manager's frame (title bar
    /// and borders) when it has one, for keeping snow off it.
    pub fn screen_rect(&mut self) -> Option<(i32, i32, i32, i32)> {
        if !self.visible {
            return None;
        }
        if self.place.is_none() || self.placed.elapsed() >= PLACE {
            self.placed = Instant::now();
            let origin = self
                .c
                .conn
                .translate_coordinates(self.window, self.c.root, 0, 0)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .map(|reply| (i32::from(reply.dst_x), i32::from(reply.dst_y)));
            // Left, right, top, bottom.
            let frame = self
                .c
                .property_cardinal(self.window, self.c.atoms._NET_FRAME_EXTENTS);
            let extents = match frame[..] {
                [l, r, t, b] => (l as i32, r as i32, t as i32, b as i32),
                _ => (0, 0, 0, 0),
            };
            self.place = origin.map(|o| (o, extents));
        }
        let ((x, y), (l, r, t, b)) = self.place?;
        Some((
            x - l,
            y - t,
            x + i32::from(self.width) + r,
            y + i32::from(self.height) + b,
        ))
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        let _ = self.c.conn.free_gc(self.gc);
        let _ = self.c.conn.destroy_window(self.window);
        let _ = self.c.conn.flush();
    }
}
