//! Transparent, click-through overlay window covering the whole root window.
//!
//! The window uses a 32-bit ARGB visual, so a compositing window manager blends it with the desktop.
//! It is override-redirect (the window manager never decorates or moves it) and its input shape is empty,
//! which lets all mouse events pass through to the windows below.

use super::conn::Conn;
use super::shm::ShmBuffer;
use std::sync::Arc;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::shm::ConnectionExt as _;
use x11rb::protocol::xproto::{
    ClipOrdering, ColormapAlloc, ConfigureWindowAux, ConnectionExt as _, CreateGCAux,
    CreateWindowAux, EventMask, Gcontext, ImageFormat, ImageOrder, PropMode, StackMode,
    VisualClass, Visualid, Window, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;

pub struct Overlay {
    c: Arc<Conn>,
    window: Window,
    gc: Gcontext,
    width: u16,
    height: u16,
    pixels: Pixels,
    /// A `ShmPutImage` was sent and its completion event has not arrived, so the server may still read `pixels`.
    shm_pending: bool,
    visible: bool,
}

/// Premultiplied BGRA, top-down, `width * height * 4` bytes.
enum Pixels {
    /// Uploaded with `PutImage`.
    Heap(Vec<u8>),
    /// Shared with the X server, uploaded with `ShmPutImage`.
    Shared(ShmBuffer),
}

impl Pixels {
    /// A transparent buffer for `width` x `height` pixels, shared with the server if it can be.
    fn new(c: &Arc<Conn>, width: u16, height: u16, report: bool) -> Self {
        let len = width as usize * height as usize * 4;
        match ShmBuffer::create(c, len) {
            Ok(shm) => Pixels::Shared(shm),
            Err(reason) => {
                if report {
                    eprintln!(
                        "snowfall: MIT-SHM unavailable ({reason}), uploading frames with PutImage"
                    );
                }
                Pixels::Heap(vec![0; len])
            }
        }
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        match self {
            Pixels::Heap(buf) => buf,
            Pixels::Shared(shm) => shm.as_mut_slice(),
        }
    }
}

/// Finds a 32-bit TrueColor visual with the usual ARGB layout.
pub(super) fn argb_visual(c: &Conn) -> Option<Visualid> {
    c.screen()
        .allowed_depths
        .iter()
        .filter(|d| d.depth == 32)
        .flat_map(|d| d.visuals.iter())
        .find(|v| v.class == VisualClass::TRUE_COLOR && v.red_mask == 0x00ff_0000)
        .map(|v| v.visual_id)
}

impl Overlay {
    pub fn new(c: Arc<Conn>) -> Result<Self, String> {
        let screen = c.screen();
        let (width, height) = (screen.width_in_pixels, screen.height_in_pixels);

        if c.conn.setup().image_byte_order != ImageOrder::LSB_FIRST {
            eprintln!("snowfall: big-endian X servers are not supported, colors may be wrong");
        }

        let visual = argb_visual(&c).ok_or(
            "the X server has no 32-bit ARGB visual, so a transparent overlay is impossible",
        )?;
        shape::query_version(&c.conn)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| format!("the X server lacks the SHAPE extension: {e}"))?;

        let map_err = |e: x11rb::errors::ConnectionError| e.to_string();
        let colormap = c.conn.generate_id().map_err(|e| e.to_string())?;
        c.conn
            .create_colormap(ColormapAlloc::NONE, colormap, c.root, visual)
            .map_err(map_err)?;

        let window = c.conn.generate_id().map_err(|e| e.to_string())?;
        c.conn
            .create_window(
                32,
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
                    .background_pixel(0)
                    .border_pixel(0)
                    .override_redirect(1)
                    .colormap(colormap)
                    .event_mask(EventMask::NO_EVENT),
            )
            .map_err(map_err)?;

        c.conn
            .change_property8(
                PropMode::REPLACE,
                window,
                x11rb::protocol::xproto::AtomEnum::WM_NAME,
                x11rb::protocol::xproto::AtomEnum::STRING,
                b"SnowfallOverlay",
            )
            .map_err(map_err)?;

        // An empty input region makes the window invisible to the mouse.
        c.conn
            .shape_rectangles(
                shape::SO::SET,
                shape::SK::INPUT,
                ClipOrdering::UNSORTED,
                window,
                0,
                0,
                &[],
            )
            .map_err(map_err)?;

        let gc = c.conn.generate_id().map_err(|e| e.to_string())?;
        c.conn
            .create_gc(gc, window, &CreateGCAux::new())
            .map_err(map_err)?;

        c.conn.map_window(window).map_err(map_err)?;
        c.conn
            .configure_window(
                window,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )
            .map_err(map_err)?;
        c.conn.flush().map_err(map_err)?;

        let pixels = Pixels::new(&c, width, height, true);

        Ok(Self {
            c,
            window,
            gc,
            width,
            height,
            pixels,
            shm_pending: false,
            visible: true,
        })
    }

    pub fn window(&self) -> Window {
        self.window
    }

    /// Virtual screen as (left, top, right, bottom).
    pub fn bounds(&self) -> (i32, i32, i32, i32) {
        (0, 0, self.width as i32, self.height as i32)
    }

    /// Gives the overlay the root window's current size, which changes when a display is added, removed or set to
    /// another resolution. Returns whether it changed. Call only while no `ShmPutImage` is pending.
    pub fn update_bounds(&mut self) -> bool {
        let Some(geometry) = self
            .c
            .conn
            .get_geometry(self.c.root)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
        else {
            return false;
        };
        let (width, height) = (geometry.width, geometry.height);
        if (width, height) == (self.width, self.height) || width == 0 || height == 0 {
            return false;
        }
        let _ = self.c.conn.configure_window(
            self.window,
            &ConfigureWindowAux::new()
                .width(u32::from(width))
                .height(u32::from(height)),
        );
        let _ = self.c.conn.flush();
        self.pixels = Pixels::new(&self.c, width, height, false);
        self.width = width;
        self.height = height;
        true
    }

    pub fn pixmap_mut(&mut self) -> tiny_skia::PixmapMut<'_> {
        tiny_skia::PixmapMut::from_bytes(
            self.pixels.as_mut_slice(),
            self.width as u32,
            self.height as u32,
        )
        .expect("overlay buffer matches its size")
    }

    pub fn set_visible(&mut self, visible: bool) {
        if visible == self.visible {
            return;
        }
        self.visible = visible;
        let _ = if visible {
            self.c.conn.map_window(self.window).map(drop)
        } else {
            self.c.conn.unmap_window(self.window).map(drop)
        };
        if visible {
            let _ = self.c.conn.configure_window(
                self.window,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            );
        }
        let _ = self.c.conn.flush();
    }

    /// Raises the overlay above windows that were mapped after it.
    pub fn raise(&self) {
        let _ = self.c.conn.configure_window(
            self.window,
            &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        );
    }

    /// True while the X server may still be reading the shared buffer; drawing must wait until
    /// [`Overlay::shm_completed`] is called for the `ShmCompletion` event.
    pub fn shm_pending(&self) -> bool {
        self.shm_pending
    }

    pub fn shm_completed(&mut self) {
        self.shm_pending = false;
    }

    /// Makes (left, top, right, bottom) on the root window fully transparent in the current frame: the settings
    /// window lies below the overlay, and no snow is drawn over it.
    pub fn clear_rect(&mut self, (left, top, right, bottom): (i32, i32, i32, i32)) {
        let (w, h) = (i32::from(self.width), i32::from(self.height));
        let (l, r) = (left.clamp(0, w) as usize, right.clamp(0, w) as usize);
        let (t, b) = (top.clamp(0, h) as usize, bottom.clamp(0, h) as usize);
        if l >= r || t >= b {
            return;
        }
        let stride = self.width as usize * 4;
        let pixels = self.pixels.as_mut_slice();
        for row in t..b {
            pixels[row * stride + l * 4..row * stride + r * 4].fill(0);
        }
    }

    /// Shows the pixel buffer in the window.
    pub fn present(&mut self) {
        let _ = self.present_area(None);
    }

    /// Shows the pixel buffer; with `area` (left, top, right, bottom) only that part, the rest of the window keeps
    /// what it showed. Returns whether the update was sent.
    pub fn present_area(&mut self, area: Option<(i32, i32, i32, i32)>) -> bool {
        if !self.visible {
            return false;
        }
        let (w, h) = (i32::from(self.width), i32::from(self.height));
        let (left, top, right, bottom) = area.map_or((0, 0, w, h), |(l, t, r, b)| {
            (l.clamp(0, w), t.clamp(0, h), r.clamp(0, w), b.clamp(0, h))
        });
        if left >= right || top >= bottom {
            return true;
        }
        match &mut self.pixels {
            Pixels::Shared(shm) => {
                let seg = shm.seg();
                let sent = self.c.conn.shm_put_image(
                    self.window,
                    self.gc,
                    self.width,
                    self.height,
                    left as u16,
                    top as u16,
                    (right - left) as u16,
                    (bottom - top) as u16,
                    left as i16,
                    top as i16,
                    32,
                    ImageFormat::Z_PIXMAP.into(),
                    true,
                    seg,
                    0,
                );
                self.shm_pending = sent.is_ok();
                self.c.conn.flush().is_ok() && self.shm_pending
            }
            // Whole rows: PutImage takes the rows it sends as they lie in memory.
            Pixels::Heap(buf) => put_image_rows(
                &self.c,
                self.window,
                self.gc,
                self.width,
                top as usize..bottom as usize,
                32,
                buf,
            ),
        }
    }
}

/// Uploads `buf` (4 bytes a pixel) to a window of `depth` with `PutImage`, in horizontal bands that fit into one X
/// request.
pub(super) fn put_image_in_bands(
    c: &Conn,
    window: Window,
    gc: Gcontext,
    width: u16,
    height: u16,
    depth: u8,
    buf: &[u8],
) {
    let _ = put_image_rows(c, window, gc, width, 0..height as usize, depth, buf);
}

/// Uploads the rows `rows` of `buf` (4 bytes a pixel, `width` wide) to the same rows of a window of `depth`, in bands
/// that fit into one X request.
/// Returns whether every band was sent.
fn put_image_rows(
    c: &Conn,
    window: Window,
    gc: Gcontext,
    width: u16,
    rows: std::ops::Range<usize>,
    depth: u8,
    buf: &[u8],
) -> bool {
    let row_bytes = width as usize * 4;
    // A PutImage request has a 24-byte header; leave some more slack.
    let max_bytes = c.conn.maximum_request_bytes().saturating_sub(64);
    let rows_per_band = (max_bytes / row_bytes).clamp(1, rows.len().max(1));

    let mut y = rows.start;
    while y < rows.end {
        let count = rows_per_band.min(rows.end - y);
        let data = &buf[y * row_bytes..(y + count) * row_bytes];
        if c.conn
            .put_image(
                ImageFormat::Z_PIXMAP,
                window,
                gc,
                width,
                count as u16,
                0,
                y as i16,
                0,
                depth,
                data,
            )
            .is_err()
        {
            return false;
        }
        y += count;
    }
    c.conn.flush().is_ok()
}

impl Drop for Overlay {
    fn drop(&mut self) {
        let _ = self.c.conn.free_gc(self.gc);
        let _ = self.c.conn.destroy_window(self.window);
        let _ = self.c.conn.flush();
    }
}
