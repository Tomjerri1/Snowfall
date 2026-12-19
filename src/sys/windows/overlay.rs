//! Layered, click-through overlay window and presentation through `UpdateLayeredWindow`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetSystemMetrics,
    LoadCursorW, PeekMessageW, PostQuitMessage, RegisterClassW, ShowWindow, TranslateMessage,
    UnregisterClassW, UpdateLayeredWindowIndirect, IDC_ARROW, MSG, PM_REMOVE, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, ULW_ALPHA,
    UPDATELAYEREDWINDOWINFO, WM_CLOSE, WM_DESTROY, WM_HOTKEY, WM_QUIT, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub struct Overlay {
    hwnd: HWND,
    origin_x: i32,
    origin_y: i32,
    width: i32,
    height: i32,
    hdc: HDC,
    hmem_dc: HDC,
    hbmp: HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *mut c_void,
}

unsafe impl Send for Overlay {}
unsafe impl Sync for Overlay {}

/// Set by the overlay's window procedure (the quit hotkey, the window closed) and read by `pump_messages`.
static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            if wparam.0 == 1 {
                QUIT_REQUESTED.store(true, Ordering::Relaxed);
            }
            LRESULT(0)
        }
        WM_DESTROY | WM_CLOSE => {
            QUIT_REQUESTED.store(true, Ordering::Relaxed);
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

impl Overlay {
    pub fn new() -> Self {
        unsafe {
            let hinstance = HINSTANCE(std::ptr::null_mut());
            let class_name = windows::core::w!("SnowfallOverlayClass");

            let wnd_class = WNDCLASSW {
                style: Default::default(),
                lpfnWndProc: Some(wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: Default::default(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: Default::default(),
                lpszMenuName: windows::core::PCWSTR::null(),
                lpszClassName: class_name,
            };

            let _ = RegisterClassW(&wnd_class);

            let (origin_x, origin_y, width, height) = virtual_screen();
            // A session can start with no display yet (autostart in a disconnected remote session): start 1x1, and
            // `update_bounds` takes the real size once there is one.
            let (width, height) = start_size(width, height);

            let ex_style = WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE;
            let style = WS_POPUP;

            let hwnd = CreateWindowExW(
                ex_style,
                class_name,
                windows::core::w!("SnowfallOverlay"),
                style,
                origin_x,
                origin_y,
                width,
                height,
                None,
                None,
                hinstance,
                None,
            )
            .expect("Failed to create overlay window");

            super::tracker::OVERLAY_HWND
                .store(hwnd.0 as isize, std::sync::atomic::Ordering::Release);

            // Register global hotkey Ctrl+Alt+Q (ID 1)
            let _ = RegisterHotKey(hwnd, 1, MOD_CONTROL | MOD_ALT, 0x51); // 0x51 is 'Q'

            let hdc = GetDC(hwnd);
            let hmem_dc = CreateCompatibleDC(hdc);

            // Too large for the memory there is right now: start 1x1 too, and `update_bounds` tries the full size
            // again at its next check.
            let (hbmp, bits_ptr, width, height) = match create_dib(hmem_dc, width, height) {
                Some((hbmp, bits)) => (hbmp, bits, width, height),
                None => {
                    let (hbmp, bits) =
                        create_dib(hmem_dc, 1, 1).expect("Failed to create DIB section");
                    (hbmp, bits, 1, 1)
                }
            };

            let old_bmp = SelectObject(hmem_dc, HGDIOBJ(hbmp.0));

            let _ = ShowWindow(hwnd, SW_SHOW);

            Self {
                hwnd,
                origin_x,
                origin_y,
                width,
                height,
                hdc,
                hmem_dc,
                hbmp,
                old_bmp,
                bits: bits_ptr,
            }
        }
    }

    /// Virtual screen as (left, top, right, bottom).
    pub fn bounds(&self) -> (i32, i32, i32, i32) {
        (
            self.origin_x,
            self.origin_y,
            self.origin_x + self.width,
            self.origin_y + self.height,
        )
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Follows a change of the virtual screen (a display added, removed, rearranged or set to another resolution):
    /// gives the overlay the new size and place. Returns whether anything changed. The new buffer starts transparent.
    pub fn update_bounds(&mut self) -> bool {
        let (x, y, width, height) = unsafe { virtual_screen() };
        if (x, y, width, height) == (self.origin_x, self.origin_y, self.width, self.height)
            || width <= 0
            || height <= 0
        {
            return false;
        }
        // SAFETY: `hmem_dc` is this overlay's memory DC; the old bitmap is deselected before it is deleted.
        unsafe {
            let Some((hbmp, bits)) = create_dib(self.hmem_dc, width, height) else {
                return false;
            };
            SelectObject(self.hmem_dc, HGDIOBJ(hbmp.0));
            let _ = DeleteObject(HGDIOBJ(self.hbmp.0));
            self.hbmp = hbmp;
            self.bits = bits;
        }
        self.origin_x = x;
        self.origin_y = y;
        self.width = width;
        self.height = height;
        true
    }

    pub fn pixmap_mut(&mut self) -> tiny_skia::PixmapMut<'_> {
        let len = (self.width * self.height * 4) as usize;
        let slice = unsafe { std::slice::from_raw_parts_mut(self.bits as *mut u8, len) };
        tiny_skia::PixmapMut::from_bytes(slice, self.width as u32, self.height as u32)
            .expect("Failed to create PixmapMut from DIB bits")
    }

    /// Makes `rect` (screen pixels) fully transparent in the next frame.
    pub fn clear_screen_rect(&mut self, rect: windows::Win32::Foundation::RECT) {
        if self.bits.is_null() {
            return;
        }
        let left = (rect.left - self.origin_x).clamp(0, self.width) as usize;
        let right = (rect.right - self.origin_x).clamp(0, self.width) as usize;
        let top = (rect.top - self.origin_y).clamp(0, self.height) as usize;
        let bottom = (rect.bottom - self.origin_y).clamp(0, self.height) as usize;
        if left >= right || top >= bottom {
            return;
        }
        let stride = self.width as usize * 4;
        // SAFETY: `bits` is the DIB section of `width * height` 32-bit pixels, and the rows and columns are
        // clamped to it.
        let pixels = unsafe {
            std::slice::from_raw_parts_mut(self.bits as *mut u8, stride * self.height as usize)
        };
        for row in top..bottom {
            pixels[row * stride + left * 4..row * stride + right * 4].fill(0);
        }
    }

    pub fn present(&mut self) {
        let _ = self.present_area(None);
    }

    /// Shows the buffer; with `area` (left, top, right, bottom, in overlay pixels) only that part, the rest of the
    /// window keeps what it showed. Returns whether the window was updated.
    pub fn present_area(&mut self, area: Option<(i32, i32, i32, i32)>) -> bool {
        if self.width <= 0 || self.height <= 0 || self.bits.is_null() {
            return false;
        }
        let pt_src = POINT { x: 0, y: 0 };
        let sz = SIZE {
            cx: self.width,
            cy: self.height,
        };
        let pt_dst = POINT {
            x: self.origin_x,
            y: self.origin_y,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let dirty = area.map(|(left, top, right, bottom)| RECT {
            left,
            top,
            right,
            bottom,
        });
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            hdcDst: HDC::default(),
            pptDst: &pt_dst,
            psize: &sz,
            hdcSrc: self.hmem_dc,
            pptSrc: &pt_src,
            crKey: COLORREF(0),
            pblend: &blend,
            dwFlags: ULW_ALPHA,
            prcDirty: dirty
                .as_ref()
                .map_or(std::ptr::null(), |r| r as *const RECT),
        };
        // SAFETY: every pointer in `info` points to a local that outlives the call; the DC holds the overlay's DIB.
        unsafe { UpdateLayeredWindowIndirect(self.hwnd, &info).as_bool() }
    }

    pub fn pump_messages(&mut self) -> bool {
        unsafe {
            if QUIT_REQUESTED.load(Ordering::Relaxed) {
                return false;
            }
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).into() {
                if msg.message == WM_QUIT {
                    QUIT_REQUESTED.store(true, Ordering::Relaxed);
                    return false;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            !QUIT_REQUESTED.load(Ordering::Relaxed)
        }
    }
}

/// The virtual screen (all displays) as (left, top, width, height).
/// The overlay's size to start with for a virtual screen of `width` x `height`: at least one pixel each way.
fn start_size(width: i32, height: i32) -> (i32, i32) {
    (width.max(1), height.max(1))
}

unsafe fn virtual_screen() -> (i32, i32, i32, i32) {
    (
        GetSystemMetrics(SM_XVIRTUALSCREEN),
        GetSystemMetrics(SM_YVIRTUALSCREEN),
        GetSystemMetrics(SM_CXVIRTUALSCREEN),
        GetSystemMetrics(SM_CYVIRTUALSCREEN),
    )
}

/// A top-down 32-bit DIB section of `width` x `height` pixels for `hdc`, and its pixels (zeroed by the system).
unsafe fn create_dib(hdc: HDC, width: i32, height: i32) -> Option<(HBITMAP, *mut c_void)> {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [Default::default(); 1],
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let hbmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        return None;
    }
    Some((hbmp, bits))
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterHotKey(self.hwnd, 1);
            if !self.old_bmp.0.is_null() {
                let _ = SelectObject(self.hmem_dc, self.old_bmp);
            }
            if !self.hbmp.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.hbmp.0));
            }
            if !self.hmem_dc.is_invalid() {
                let _ = DeleteDC(self.hmem_dc);
            }
            if !self.hdc.is_invalid() {
                let _ = ReleaseDC(self.hwnd, self.hdc);
            }
            let _ = DestroyWindow(self.hwnd);
            let _ = UnregisterClassW(
                windows::core::w!("SnowfallOverlayClass"),
                HINSTANCE(std::ptr::null_mut()),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_with_at_least_one_pixel() {
        assert_eq!(start_size(0, 0), (1, 1));
        assert_eq!(start_size(-5, 1080), (1, 1080));
        assert_eq!(start_size(3840, 2160), (3840, 2160));
    }
}
