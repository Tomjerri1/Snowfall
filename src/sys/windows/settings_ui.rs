//! Settings UI module for snowfall configuration window.

use crate::app::{AppState, FPS_CHOICES};
use crate::tile_icons::{animation_time, icon_pixmap, TileKind};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, DeleteDC,
    DeleteObject, DrawTextW, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint,
    MonitorFromRect, ScreenToClient, SelectObject, SetBkMode, SetDIBitsToDevice, SetTextColor,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DEFAULT_QUALITY, DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DT_CENTER, DT_LEFT, DT_SINGLELINE,
    DT_VCENTER, FW_NORMAL, FW_SEMIBOLD, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, GetWindowLongPtrW, GetWindowRect,
    IsWindowVisible, KillTimer, LoadCursorW, LoadIconW, RegisterClassW, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, GWLP_USERDATA,
    HTCAPTION, HTCLIENT, HWND_TOPMOST, IDC_ARROW, SPI_GETWORKAREA, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOW, WM_CLOSE, WM_CREATE, WM_DESTROY,
    WM_DPICHANGED, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCALCSIZE,
    WM_NCHITTEST, WM_PAINT, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP, WS_SYSMENU,
};

// Layout constants
/// HWND of the settings window, 0 until it is created.
static SETTINGS_HWND: AtomicUsize = AtomicUsize::new(0);

use crate::ui_skin::{
    self, fps_segment, tile_label, Box4, Hot, Rgb, ACC_HEADER_TOP, CLIENT_HEIGHT, CLIENT_WIDTH,
    FPS_TOP, GRAB, HEADING_TEXT, MARGIN_X, MUTED_TEXT, SLIDER_TOPS, SWITCH_ROW_HEIGHT, SWITCH_TOPS,
    TEXT, TILES_TOP, TILE_GAP, TILE_HEIGHT, TILE_WIDTH, TITLE_HEIGHT, TRACK_WIDTH, UPDATE_TOP,
    VALUE_TEXT,
};

/// The mouse left the window, after `TrackMouseEvent` asked (in the Controls feature of the `windows` crate).
const WM_MOUSELEAVE: u32 = 0x02A3;

#[derive(Clone, Copy, PartialEq)]
enum SliderKind {
    Intensity,
    Opacity,
    Strength,
}

struct SettingsData {
    state: Arc<AppState>,
    /// The control under the mouse, whether the button is down on it, and whether Windows was asked to say when
    /// the mouse leaves.
    hot: Hot,
    pressed: bool,
    tracking: bool,
    /// The slider being dragged, and how far the thumb's centre was from the mouse when it was grabbed.
    dragging: Option<(SliderKind, i32)>,
    /// The mouse is over the title bar's close button, and pressed it.
    close_hot: bool,
    close_pressed: bool,
}

/// Whether (`x`, `y`) in the layout's coordinates (the title bar above them, at negative `y`) is on the close button.
fn on_close(x: i32, y: i32) -> bool {
    let (l, t, r, b) = ui_skin::CLOSE_BOX;
    ui_skin::inside((l, t - TITLE_HEIGHT, r, b - TITLE_HEIGHT - 1), x, y)
}

const WINDOW_STYLE: windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE =
    windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0);
const WINDOW_EX_STYLE: windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE =
    windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0);

/// The layout is drawn in pixels at 100% scaling (96 DPI) and scaled to the window's DPI.
fn scale_for(dpi: u32) -> f32 {
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

/// How much the window is shrunk below its DPI scaling to fit its screen's work area (1.0: not at all), as `f32` bits.
static FIT: AtomicU32 = AtomicU32::new(0x3f80_0000);

fn fit() -> f32 {
    f32::from_bits(FIT.load(Ordering::Relaxed))
}

/// The scale the window is drawn at: its DPI's, shrunk to fit the screen.
fn window_scale(hwnd: HWND) -> f32 {
    // SAFETY: `hwnd` is the settings window.
    scale_for(unsafe { GetDpiForWindow(hwnd) }) * fit()
}

/// The window's outer size for a client area of `CLIENT_WIDTH` x `CLIENT_HEIGHT` at 100%, scaled to `dpi` and shrunk
/// to fit.
fn window_size(dpi: u32) -> (i32, i32) {
    outer_size(dpi, scale_for(dpi) * fit())
}

/// Shrinks the window, if it has to be, so that at `dpi` it fits `work` with a margin: on a small screen at a high
/// scaling (1366 x 768 at 125%) the whole layout would be taller than the screen, its title bar out of reach.
fn fit_to(dpi: u32, work: &RECT) {
    let full = scale_for(dpi);
    let (w, h) = outer_size(dpi, full);
    let (client_w, client_h) = (
        CLIENT_WIDTH as f32 * full,
        (CLIENT_HEIGHT + TITLE_HEIGHT) as f32 * full,
    );
    let room_w = (work.right - work.left - 24) as f32 - (w as f32 - client_w);
    let room_h = (work.bottom - work.top - 24) as f32 - (h as f32 - client_h);
    let fit = (room_w / client_w).min(room_h / client_h).clamp(0.4, 1.0);
    FIT.store(fit.to_bits(), Ordering::Relaxed);
}

/// The outer size for a client area of `CLIENT_WIDTH` x `CLIENT_HEIGHT` at 100%, scaled by `scale`.
fn outer_size(_dpi: u32, scale: f32) -> (i32, i32) {
    // The window draws its own title bar and has no frame: its size is the layout's and the title bar's.
    (
        (CLIENT_WIDTH as f32 * scale).round() as i32,
        ((CLIENT_HEIGHT + TITLE_HEIGHT) as f32 * scale).round() as i32,
    )
}

/// DPI of the primary monitor, where the window opens (above the taskbar's corner).
fn primary_dpi() -> u32 {
    let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
    // SAFETY: the primary monitor always exists; the out pointers are valid u32s.
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_err() {
            return 96;
        }
    }
    dpi_x
}

/// Sizes the window for the primary monitor's scaling and puts it in the bottom-right corner of its work area.
fn place_window(hwnd: HWND) {
    let mut work = RECT::default();
    let mut rect = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut RECT as *mut std::ffi::c_void),
            Default::default(),
        );
        let dpi = primary_dpi();
        fit_to(dpi, &work);
        let (w, h) = window_size(dpi);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            work.right - w - 12,
            work.bottom - h - 12,
            w,
            h,
            // The frame is gone (WM_NCCALCSIZE): Windows has to measure it again.
            SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        // Moving to another monitor may have rescaled the window (WM_DPICHANGED): align it to the corner again.
        let _ = GetWindowRect(hwnd, &mut rect);
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        let x = work.right - w - 12;
        let y = work.bottom - h - 12;
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Mouse position in `lparam` (client pixels) in the 100% layout's coordinates.
fn layout_point(hwnd: HWND, lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    let scale = window_scale(hwnd);
    // Below the title bar the layout starts.
    (
        (x as f32 / scale).round() as i32,
        (y as f32 / scale).round() as i32 - TITLE_HEIGHT,
    )
}

/// The settings window's frame on screen, if it is open.
pub fn visible_rect() -> Option<RECT> {
    let hwnd_val = SETTINGS_HWND.load(Ordering::Acquire);
    if hwnd_val == 0 {
        return None;
    }
    let hwnd = HWND(hwnd_val as *mut std::ffi::c_void);
    let mut rect = RECT::default();
    // SAFETY: plain queries; a stale handle only makes them fail. The visible frame, without the invisible
    // resize borders, comes from DWM.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        if windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut std::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_err()
        {
            let _ = GetWindowRect(hwnd, &mut rect);
        }
    }
    Some(rect)
}

/// Toggle the settings window visibility or create it if not yet created.
pub fn toggle(state: &Arc<AppState>) {
    let hwnd_val = SETTINGS_HWND.load(Ordering::Acquire);
    if hwnd_val == 0 {
        create_hidden(state);
    }
    let hwnd_val = SETTINGS_HWND.load(Ordering::Acquire);
    if hwnd_val != 0 {
        let hwnd = HWND(hwnd_val as *mut std::ffi::c_void);
        unsafe {
            if IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else {
                place_window(hwnd);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

#[allow(clippy::manual_dangling_ptr)]
pub fn create_hidden(state: &Arc<AppState>) {
    let hwnd_val = SETTINGS_HWND.load(Ordering::Acquire);
    if hwnd_val != 0 {
        return;
    }
    unsafe {
        let hinstance = HINSTANCE(std::ptr::null_mut());
        let class_name = windows::core::w!("SnowfallSettings");

        let hcursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        // 1 is a MAKEINTRESOURCE icon id, not a dangling pointer
        let hicon = GetModuleHandleW(None)
            .and_then(|h| LoadIconW(h, windows::core::PCWSTR(1 as *const u16)))
            .unwrap_or_default();

        let wnd_class = WNDCLASSW {
            style: Default::default(),
            lpfnWndProc: Some(settings_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: hicon,
            hCursor: hcursor,
            hbrBackground: Default::default(),
            lpszMenuName: windows::core::PCWSTR::null(),
            lpszClassName: class_name,
        };

        let _ = RegisterClassW(&wnd_class);

        let (width, height) = window_size(primary_dpi());

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE,
            class_name,
            windows::core::w!("Snowfall Settings"),
            WINDOW_STYLE,
            -32000,
            -32000,
            width,
            height,
            None,
            None,
            hinstance,
            None,
        )
        .expect("Failed to create settings window");

        SETTINGS_HWND.store(hwnd.0 as usize, Ordering::Release);

        let settings_data = Box::new(SettingsData {
            state: state.clone(),
            dragging: None,
            close_hot: false,
            close_pressed: false,
            hot: Hot::None,
            pressed: false,
            tracking: false,
        });
        let data_ptr = Box::into_raw(settings_data) as isize;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, data_ptr);

        // Enable immersive dark mode (attribute 20)
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(20),
            &dark as *const i32 as *const std::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        // Windows 11: the title bar in the background's colour (DWMWA_CAPTION_COLOR); older versions ignore it.
        let caption = colorref(ui_skin::TITLE_BAR);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(35),
            &caption as *const COLORREF as *const std::ffi::c_void,
            std::mem::size_of::<COLORREF>() as u32,
        );

        // Without a frame Windows 11 no longer rounds the corners by itself: ask (DWMWA_WINDOW_CORNER_PREFERENCE =
        // DWMWCP_ROUND), and give the edge a cold hairline (DWMWA_BORDER_COLOR). Older versions ignore both.
        let round: i32 = 2;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(33),
            &round as *const i32 as *const std::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let border = colorref((0x2E, 0x40, 0x5C));
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(34),
            &border as *const COLORREF as *const std::ffi::c_void,
            std::mem::size_of::<COLORREF>() as u32,
        );

        place_window(hwnd);
    }
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let _ = SetTimer(hwnd, 1, 250, None);
            let _ = SetTimer(hwnd, ANIMATION_TIMER, 66, None);
            LRESULT(0)
        }
        // No frame: the whole window is client area, and the title bar is drawn here.
        WM_NCCALCSIZE if wparam.0 != 0 => LRESULT(0),
        // The title bar moves the window, except on its close button.
        WM_NCHITTEST => {
            let mut point = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = ScreenToClient(hwnd, &mut point);
            let scale = window_scale(hwnd);
            let (x, y) = (
                (point.x as f32 / scale).round() as i32,
                (point.y as f32 / scale).round() as i32 - TITLE_HEIGHT,
            );
            if y < 0 && !on_close(x, y) {
                LRESULT(HTCAPTION as isize)
            } else {
                LRESULT(HTCLIENT as isize)
            }
        }
        WM_TIMER => {
            if wparam.0 == 1 {
                let _ = InvalidateRect(hwnd, None, false);
            } else if wparam.0 == ANIMATION_TIMER && IsWindowVisible(hwnd).as_bool() {
                // Only the tiles move, and only while one of them is on.
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                if ptr != 0 {
                    let state = &(*(ptr as *const SettingsData)).state;
                    if state.acc_windows.load(Ordering::Relaxed)
                        || state.acc_dock.load(Ordering::Relaxed)
                        || state.acc_ground.load(Ordering::Relaxed)
                    {
                        let tiles = tiles_rect(window_scale(hwnd));
                        let _ = InvalidateRect(hwnd, Some(&tiles), false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            let scale = window_scale(hwnd);

            // The icons' snowfall repaints only the tiles, many times a second: then only those are drawn, into a
            // buffer of their size. Anything else redraws the whole window.
            let tiles = tiles_rect(scale);
            let p = ps.rcPaint;
            let tiles_only = p.left >= tiles.left
                && p.top >= tiles.top
                && p.right <= tiles.right
                && p.bottom <= tiles.bottom;
            let mut area = RECT::default();
            if tiles_only {
                area = tiles;
            } else {
                let _ = GetClientRect(hwnd, &mut area);
            }
            let cx = area.right - area.left;
            let cy = area.bottom - area.top;

            let mem_dc = CreateCompatibleDC(hdc);
            let hbmp = CreateCompatibleBitmap(hdc, cx, cy);
            let old_bmp = SelectObject(mem_dc, HGDIOBJ(hbmp.0));

            if ptr != 0 {
                let data = &*(ptr as *const SettingsData);
                // The switches are not drawn for the tiles' animation: no need to read the registry 15 times a
                // second.
                let autostart = !tiles_only && super::autostart::is_enabled();
                let look = ui_skin::look(&data.state, autostart, data.hot, data.pressed);
                // The glass, the controls and the icons with tiny-skia, then the text on top with GDI (ClearType).
                let title = tiny_skia::Transform::from_scale(scale, scale)
                    .post_translate(-area.left as f32, -area.top as f32);
                let transform = title.post_translate(0.0, TITLE_HEIGHT as f32 * scale);
                if let Some(mut pixmap) = skin_pixmap(cx, cy, transform, &look, tiles_only, scale) {
                    if !tiles_only {
                        ui_skin::paint_title(
                            &mut pixmap,
                            title,
                            (CLIENT_WIDTH as f32, TITLE_HEIGHT as f32),
                            Some((data.close_hot, data.close_pressed)),
                        );
                    }
                    blit_pixmap(mem_dc, pixmap);
                }
                // The text is laid out at the window's own pixel size (fonts made that tall, boxes scaled), not
                // drawn small and stretched: stretched GDI text keeps the small size's spacing, and letters such
                // as "St" run together.
                if !tiles_only {
                    TEXT_PLACE.set((scale, -area.left as f32, -area.top as f32));
                    draw_title_text(mem_dc);
                }
                TEXT_PLACE.set((
                    scale,
                    -area.left as f32,
                    (TITLE_HEIGHT as f32 * scale) - area.top as f32,
                ));
                draw_texts(mem_dc, &data.state, &look, tiles_only);
            }

            let _ = BitBlt(
                hdc,
                area.left,
                area.top,
                cx,
                cy,
                mem_dc,
                0,
                0,
                windows::Win32::Graphics::Gdi::SRCCOPY,
            );

            SelectObject(mem_dc, old_bmp);
            let _ = DeleteObject(HGDIOBJ(hbmp.0));
            let _ = DeleteDC(mem_dc);

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = layout_point(hwnd, lparam);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 && on_close(x, y) {
                let data = &mut *(ptr as *mut SettingsData);
                data.close_pressed = true;
                let _ = SetCapture(hwnd);
                let _ = InvalidateRect(hwnd, None, false);
            } else if ptr != 0 {
                let data = &mut *(ptr as *mut SettingsData);
                data.hot = ui_skin::hot_at(x, y);
                data.pressed = true;
                if let Some(slider) = hit_test_slider(x, y) {
                    // Grabbed by the thumb, the value moves with the mouse from where it is; pressed elsewhere on
                    // the track, it jumps there.
                    let thumb = thumb_x(&data.state, slider);
                    let on_thumb = (x - thumb).abs() <= GRAB;
                    data.dragging = Some((slider, if on_thumb { thumb - x } else { 0 }));
                    let _ = SetCapture(hwnd);
                    if !on_thumb {
                        update_slider_from_mouse(data, slider, x);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                } else {
                    handle_click(&data.state, x, y);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                let data = &mut *(ptr as *mut SettingsData);
                let (x, y) = layout_point(hwnd, lparam);
                let close = on_close(x, y);
                if close != data.close_hot {
                    data.close_hot = close;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                if let Some((slider, offset)) = data.dragging {
                    update_slider_from_mouse(data, slider, x + offset);
                    let _ = InvalidateRect(hwnd, None, false);
                } else {
                    // Light what the mouse is over, and have Windows say when it leaves the window.
                    if !data.tracking {
                        let mut track = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        data.tracking = TrackMouseEvent(&mut track).is_ok();
                    }
                    let hot = ui_skin::hot_at(x, y);
                    if hot != data.hot {
                        data.hot = hot;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                let data = &mut *(ptr as *mut SettingsData);
                data.tracking = false;
                if data.close_hot && !data.close_pressed {
                    data.close_hot = false;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                if data.dragging.is_none() && data.hot != Hot::None {
                    data.hot = Hot::None;
                    data.pressed = false;
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        // The mouse was taken away mid-drag (Alt+Tab, a system dialog): no button-up will come, so stop dragging.
        windows::Win32::UI::WindowsAndMessaging::WM_CAPTURECHANGED => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                (*(ptr as *mut SettingsData)).dragging = None;
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                let data = &mut *(ptr as *mut SettingsData);
                let (x, y) = layout_point(hwnd, lparam);
                if data.close_pressed {
                    data.close_pressed = false;
                    data.close_hot = false;
                    let _ = ReleaseCapture();
                    // Released on the button: close it, as the system's close button did (hide it).
                    if on_close(x, y) {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if data.dragging.is_some() {
                    data.dragging = None;
                    let _ = ReleaseCapture();
                }
                data.pressed = false;
                data.hot = ui_skin::hot_at(x, y);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            // Moved to a monitor with another scaling: keep the client area the same at the new DPI, where Windows
            // suggests, shrunk to fit that monitor.
            let dpi = (wparam.0 & 0xFFFF) as u32;
            let suggested = &*(lparam.0 as *const RECT);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(
                MonitorFromRect(suggested, MONITOR_DEFAULTTONEAREST),
                &mut info,
            )
            .as_bool()
            {
                fit_to(dpi, &info.rcWork);
            }
            let (w, h) = window_size(dpi);
            let _ = SetWindowPos(
                hwnd,
                None,
                suggested.left,
                suggested.top,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        // The close button and Alt+F4 only hide the window.
        windows::Win32::UI::WindowsAndMessaging::WM_SYSCOMMAND
            if wparam.0 as u32 & 0xFFF0 == windows::Win32::UI::WindowsAndMessaging::SC_CLOSE =>
        {
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        // A WM_CLOSE that does not come from them is a request to end Snowfall: `taskkill` without /F, and so the
        // installer, sends it to the open settings window instead of the overlay.
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                let data = &*(ptr as *const SettingsData);
                data.state.quit.store(true, Ordering::Relaxed);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, 1);
            let _ = KillTimer(hwnd, ANIMATION_TIMER);
            let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            if ptr != 0 {
                let _ = Box::from_raw(ptr as *mut SettingsData);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// Button rect helpers
fn to_rect((left, top, right, bottom): Box4) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

fn fps_btn_rect(fps: usize) -> RECT {
    let index = FPS_CHOICES.iter().position(|&f| f == fps).unwrap_or(1);
    to_rect(fps_segment(index))
}

fn pause_btn_rect() -> RECT {
    to_rect(ui_skin::PAUSE_BUTTON)
}

fn stop_btn_rect() -> RECT {
    to_rect(ui_skin::STOP_BUTTON)
}

fn clear_btn_rect() -> RECT {
    to_rect(ui_skin::CLEAR_BUTTON)
}

fn update_btn_rect() -> RECT {
    to_rect(ui_skin::UPDATE_BUTTON)
}

fn hit_test_slider(x: i32, y: i32) -> Option<SliderKind> {
    ui_skin::slider_at(x, y).map(|i| {
        [
            SliderKind::Intensity,
            SliderKind::Opacity,
            SliderKind::Strength,
        ][i]
    })
}

/// Where the thumb of `slider` is drawn, in the 100% layout.
fn thumb_x(state: &AppState, slider: SliderKind) -> i32 {
    let (min, max, value) = match slider {
        SliderKind::Intensity => (50.0, 3000.0, state.target_flakes.load(Ordering::Relaxed)),
        SliderKind::Opacity => (10.0, 100.0, state.opacity.load(Ordering::Relaxed)),
        SliderKind::Strength => (25.0, 200.0, state.strength.load(Ordering::Relaxed)),
    };
    let ratio = ((value as f32 - min) / (max - min)).clamp(0.0, 1.0);
    (MARGIN_X as f32 + ratio * TRACK_WIDTH as f32).round() as i32
}

fn update_slider_from_mouse(data: &SettingsData, slider: SliderKind, x: i32) {
    let track_left = MARGIN_X;
    let ratio = ((x - track_left) as f32 / TRACK_WIDTH as f32).clamp(0.0, 1.0);

    match slider {
        SliderKind::Intensity => {
            let val = 50 + ((ratio * 2950.0 / 50.0).round() * 50.0) as usize;
            let val = val.clamp(50, 3000);
            data.state.target_flakes.store(val, Ordering::Relaxed);
        }
        SliderKind::Opacity => {
            let val = 10 + (ratio * 90.0).round() as usize;
            let val = val.clamp(10, 100);
            data.state.opacity.store(val, Ordering::Relaxed);
        }
        SliderKind::Strength => {
            let val = 25 + (ratio * 175.0).round() as usize;
            data.state
                .strength
                .store(val.clamp(25, 200), Ordering::Relaxed);
        }
    }
}

unsafe fn draw_text_str(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    s: &str,
    rc: &mut RECT,
    format: DRAW_TEXT_FORMAT,
) {
    let mut utf16: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = DrawTextW(hdc, &mut utf16, rc, format);
}

/// Redraws the tiles while one is on, so the snow on its icon falls (15 frames a second).
const ANIMATION_TIMER: usize = 2;

/// The Accumulate tiles' area in client pixels at `scale`, with a few pixels around for the glow of a tile that is
/// on.
fn tiles_rect(scale: f32) -> RECT {
    let device = |v: i32| (v as f32 * scale).round() as i32;
    RECT {
        left: device(MARGIN_X - 5),
        top: device(TITLE_HEIGHT + TILES_TOP - 5),
        right: device(MARGIN_X + 3 * TILE_WIDTH + 2 * TILE_GAP + 5) + 1,
        bottom: device(TITLE_HEIGHT + TILES_TOP + TILE_HEIGHT + 5) + 1,
    }
}

/// `rgb` as GDI wants it.
fn colorref(rgb: Rgb) -> COLORREF {
    COLORREF(rgb.0 as u32 | (rgb.1 as u32) << 8 | (rgb.2 as u32) << 16)
}

/// The window's glass, controls and tile icons (`cx` x `cy` pixels, the layout mapped by `transform`).
fn skin_pixmap(
    cx: i32,
    cy: i32,
    transform: tiny_skia::Transform,
    look: &ui_skin::Look,
    tiles_only: bool,
    scale: f32,
) -> Option<tiny_skia::Pixmap> {
    let mut pixmap = tiny_skia::Pixmap::new(cx.max(1) as u32, cy.max(1) as u32)?;
    ui_skin::paint(&mut pixmap, transform, look, tiles_only);
    let time = animation_time();
    for (i, kind) in [TileKind::Windows, TileKind::Dock, TileKind::Ground]
        .into_iter()
        .enumerate()
    {
        if let Some(icon) = icon_pixmap(kind, look.tiles[i], scale, time) {
            ui_skin::tile_icon(&mut pixmap, transform, i, &icon);
        }
    }
    Some(pixmap)
}

/// Copies an opaque pixmap onto the DC's bitmap at its origin, one to one.
unsafe fn blit_pixmap(hdc: windows::Win32::Graphics::Gdi::HDC, pixmap: tiny_skia::Pixmap) {
    let (width, height) = (pixmap.width(), pixmap.height());
    // tiny-skia gives RGBA; a DIB wants BGRA. The pixmap is opaque, so premultiplying changed nothing.
    let mut pixels = pixmap.take();
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32), // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    SetDIBitsToDevice(
        hdc,
        0,
        0,
        width,
        height,
        0,
        0,
        0,
        height,
        pixels.as_ptr().cast(),
        &bmi,
        DIB_RGB_COLORS,
    );
}

/// A Segoe UI font of `height` pixels at 100%, made for the scale the text is drawn at.
unsafe fn ui_font(height: i32, bold: bool) -> windows::Win32::Graphics::Gdi::HFONT {
    // Windows 11's own UI font when it is there (Segoe UI Variable), else Segoe UI. Bold is semibold, as Windows 11
    // sets headings.
    static VARIABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let variable = *VARIABLE.get_or_init(|| {
        std::env::var_os("WINDIR")
            .map(|dir| {
                std::path::Path::new(&dir)
                    .join("Fonts")
                    .join("SegUIVar.ttf")
            })
            .is_some_and(|font| font.is_file())
    });
    let face = if variable {
        windows::core::w!("Segoe UI Variable Text")
    } else {
        windows::core::w!("Segoe UI")
    };
    CreateFontW(
        (height as f32 * TEXT_PLACE.get().0).round() as i32,
        0,
        0,
        0,
        if bold { FW_SEMIBOLD.0 } else { FW_NORMAL.0 } as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        DEFAULT_QUALITY.0 as u32,
        DEFAULT_PITCH.0 as u32,
        face,
    )
}

/// The label font of the settings window, 15 px Segoe UI at 100%.
unsafe fn normal_font() -> windows::Win32::Graphics::Gdi::HFONT {
    ui_font(15, false)
}

thread_local! {
    /// How the 100% layout maps onto the buffer the text is drawn into: scale, then offset.
    static TEXT_PLACE: std::cell::Cell<(f32, f32, f32)> = const { std::cell::Cell::new((1.0, 0.0, 0.0)) };
}

/// One line of `s` in `area` (100% layout), in `color`.
unsafe fn text(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    s: &str,
    (l, t, r, b): Box4,
    color: Rgb,
    format: DRAW_TEXT_FORMAT,
) {
    let _ = SetTextColor(hdc, colorref(color));
    let (scale, dx, dy) = TEXT_PLACE.get();
    let x = |v: i32| (v as f32 * scale + dx).round() as i32;
    let y = |v: i32| (v as f32 * scale + dy).round() as i32;
    let mut rc = RECT {
        left: x(l),
        top: y(t),
        right: x(r),
        bottom: y(b),
    };
    draw_text_str(hdc, s, &mut rc, format | DT_VCENTER | DT_SINGLELINE);
}

/// The window's text, over the glass. With `tiles_only`, the tiles' labels alone.
unsafe fn draw_texts(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    state: &AppState,
    look: &ui_skin::Look,
    tiles_only: bool,
) {
    let _ = SetBkMode(hdc, TRANSPARENT);
    const DT_RIGHT: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(2);
    if tiles_only {
        // Made once per scale and kept: creating a font each frame costs more than drawing the tiles.
        static TILE_FONT: AtomicUsize = AtomicUsize::new(0);
        static TILE_FONT_SCALE: AtomicU32 = AtomicU32::new(0);
        let scale = TEXT_PLACE.get().0.to_bits();
        if TILE_FONT.load(Ordering::Relaxed) == 0
            || TILE_FONT_SCALE.load(Ordering::Relaxed) != scale
        {
            let old = TILE_FONT.swap(normal_font().0 as usize, Ordering::Relaxed);
            if old != 0 {
                let _ = DeleteObject(HGDIOBJ(old as *mut std::ffi::c_void));
            }
            TILE_FONT_SCALE.store(scale, Ordering::Relaxed);
        }
        let font = HGDIOBJ(TILE_FONT.load(Ordering::Relaxed) as *mut std::ffi::c_void);
        let old_font = SelectObject(hdc, font);
        draw_tile_labels(hdc, look);
        SelectObject(hdc, old_font);
        return;
    }

    let normal = normal_font();
    let heading = ui_font(14, true);
    let small = ui_font(12, false);
    let version = ui_font(13, false);
    let old_font = SelectObject(hdc, HGDIOBJ(normal.0));

    // Sliders.
    let flakes = state.target_flakes.load(Ordering::Relaxed) as f32;
    let values = [
        ((flakes - 50.0) * 100.0 / 2950.0).round() as usize,
        state.opacity.load(Ordering::Relaxed),
        state.strength.load(Ordering::Relaxed),
    ];
    for ((title, value), top) in ["Intensity", "Opacity", "Strength"]
        .into_iter()
        .zip(values)
        .zip(SLIDER_TOPS)
    {
        text(
            hdc,
            title,
            (MARGIN_X, top + 5, MARGIN_X + 150, top + 25),
            TEXT,
            DT_LEFT,
        );
        text(
            hdc,
            &format!("{value}%"),
            (MARGIN_X + 150, top + 5, MARGIN_X + TRACK_WIDTH, top + 25),
            VALUE_TEXT,
            DT_RIGHT,
        );
    }

    // Accumulate.
    SelectObject(hdc, HGDIOBJ(heading.0));
    text(
        hdc,
        ui_skin::HEADING,
        (
            MARGIN_X,
            ACC_HEADER_TOP,
            MARGIN_X + TRACK_WIDTH,
            ACC_HEADER_TOP + 20,
        ),
        HEADING_TEXT,
        DT_LEFT,
    );
    SelectObject(hdc, HGDIOBJ(normal.0));
    draw_tile_labels(hdc, look);

    // Switches; Autostart is read from the registry, where the installer may have set it too.
    for (title, top) in ["Height limit", "Mouse pushes snow", "Autostart"]
        .into_iter()
        .zip(SWITCH_TOPS)
    {
        text(
            hdc,
            title,
            (MARGIN_X, top, MARGIN_X + 220, top + SWITCH_ROW_HEIGHT),
            TEXT,
            DT_LEFT,
        );
    }

    // Frame rate.
    text(
        hdc,
        "Frame rate",
        (MARGIN_X, FPS_TOP, 118, FPS_TOP + ui_skin::CONTROL_HEIGHT),
        TEXT,
        DT_LEFT,
    );
    for (i, label) in ["20", "30", "60", "Auto"].into_iter().enumerate() {
        text(
            hdc,
            label,
            fps_segment(i),
            ui_skin::fps_text(look, i),
            DT_CENTER,
        );
    }

    // Pause / Stop / Clear.
    let paused = state.paused.load(Ordering::Relaxed);
    let stopped = state.snowfall_stopped.load(Ordering::Relaxed);
    for (i, (label, b)) in [
        (
            if paused { "Resume" } else { "Pause" },
            ui_skin::PAUSE_BUTTON,
        ),
        (if stopped { "Start" } else { "Stop" }, ui_skin::STOP_BUTTON),
        ("Clear", ui_skin::CLEAR_BUTTON),
    ]
    .into_iter()
    .enumerate()
    {
        text(hdc, label, b, ui_skin::button_text(look, i), DT_CENTER);
    }

    // Version and updates.
    SelectObject(hdc, HGDIOBJ(version.0));
    text(
        hdc,
        &format!("Snowfall v{}", env!("CARGO_PKG_VERSION")),
        (MARGIN_X, UPDATE_TOP, 170, UPDATE_TOP + 17),
        MUTED_TEXT,
        DT_LEFT,
    );
    let update_state = state.update_state.load(Ordering::Relaxed);
    let status = match update_state {
        1 => "Checking...".to_string(),
        2 => "You have the latest version".to_string(),
        3 => {
            let tag = state
                .update_tag
                .lock()
                .map(|l| l.clone())
                .unwrap_or_default();
            format!("Update available: {}", tag)
        }
        4 => "Check failed".to_string(),
        crate::update::STATE_DOWNLOADING => "Downloading update...".to_string(),
        crate::update::STATE_UPDATE_FAILED => "Update failed".to_string(),
        _ => String::new(),
    };
    if !status.is_empty() {
        SelectObject(hdc, HGDIOBJ(small.0));
        text(
            hdc,
            &status,
            (MARGIN_X, UPDATE_TOP + 18, 170, UPDATE_TOP + 34),
            MUTED_TEXT,
            DT_LEFT,
        );
    }
    let update_label = match update_state {
        // An installed copy updates itself; one unpacked from the zip opens the release page.
        3 if super::self_update::is_installed() => "Update now",
        3 => "Download update",
        crate::update::STATE_DOWNLOADING => "Downloading...",
        crate::update::STATE_UPDATE_FAILED => "Open download page",
        _ => "Check for updates",
    };
    SelectObject(hdc, HGDIOBJ(normal.0));
    text(
        hdc,
        update_label,
        ui_skin::UPDATE_BUTTON,
        ui_skin::button_text(look, 3),
        DT_CENTER,
    );

    SelectObject(hdc, old_font);
    for font in [normal, heading, small, version] {
        let _ = DeleteObject(HGDIOBJ(font.0));
    }
}

/// The title bar's text.
unsafe fn draw_title_text(hdc: windows::Win32::Graphics::Gdi::HDC) {
    let _ = SetBkMode(hdc, TRANSPARENT);
    let font = ui_font(14, false);
    let old = SelectObject(hdc, HGDIOBJ(font.0));
    text(
        hdc,
        "Snowfall Settings",
        (14, 0, CLIENT_WIDTH - 50, TITLE_HEIGHT),
        (0xC8, 0xD6, 0xE8),
        DT_LEFT,
    );
    SelectObject(hdc, old);
    let _ = DeleteObject(HGDIOBJ(font.0));
}

/// The Accumulate tiles' labels, in the font selected.
unsafe fn draw_tile_labels(hdc: windows::Win32::Graphics::Gdi::HDC, look: &ui_skin::Look) {
    for (i, title) in ["Windows", "Dock", "Ground"].into_iter().enumerate() {
        text(
            hdc,
            title,
            tile_label(i),
            ui_skin::tile_text(look, i),
            DT_CENTER,
        );
    }
}

/// Redraws the settings window, if open, from any thread.
fn repaint_settings() {
    let hwnd_val = SETTINGS_HWND.load(Ordering::Acquire);
    if hwnd_val != 0 {
        let hwnd = HWND(hwnd_val as *mut std::ffi::c_void);
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

fn handle_click(state: &Arc<AppState>, x: i32, y: i32) -> bool {
    // Check accumulate tiles
    let t0_l = MARGIN_X;
    let t0_r = t0_l + TILE_WIDTH;
    let t1_l = t0_r + TILE_GAP;
    let t1_r = t1_l + TILE_WIDTH;
    let t2_l = t1_r + TILE_GAP;
    let t2_r = t2_l + TILE_WIDTH;

    if (TILES_TOP..=TILES_TOP + TILE_HEIGHT).contains(&y) {
        if x >= t0_l && x <= t0_r {
            let cur = state.acc_windows.load(Ordering::Relaxed);
            state.acc_windows.store(!cur, Ordering::Relaxed);
            return true;
        }
        if x >= t1_l && x <= t1_r {
            let cur = state.acc_dock.load(Ordering::Relaxed);
            state.acc_dock.store(!cur, Ordering::Relaxed);
            return true;
        }
        if x >= t2_l && x <= t2_r {
            let cur = state.acc_ground.load(Ordering::Relaxed);
            state.acc_ground.store(!cur, Ordering::Relaxed);
            return true;
        }
    }

    // Check switches
    match ui_skin::switch_at(x, y) {
        Some(0) => {
            let cur = state.height_limit.load(Ordering::Relaxed);
            state.height_limit.store(!cur, Ordering::Relaxed);
            return true;
        }
        Some(1) => {
            let cur = state.mouse_flakes.load(Ordering::Relaxed);
            state.mouse_flakes.store(!cur, Ordering::Relaxed);
            return true;
        }
        Some(_) => {
            super::autostart::set_enabled(!super::autostart::is_enabled());
            return true;
        }
        None => {}
    }

    // Check frame rate buttons
    for fps in FPS_CHOICES {
        let r = fps_btn_rect(fps);
        if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
            state.target_fps.store(fps, Ordering::Relaxed);
            return true;
        }
    }

    // Check pause button
    let pr = pause_btn_rect();
    if x >= pr.left && x <= pr.right && y >= pr.top && y <= pr.bottom {
        let current = state.paused.load(Ordering::Relaxed);
        state.paused.store(!current, Ordering::Relaxed);
        return true;
    }

    // Check stop snowfall button
    let sr = stop_btn_rect();
    if x >= sr.left && x <= sr.right && y >= sr.top && y <= sr.bottom {
        let current = state.snowfall_stopped.load(Ordering::Relaxed);
        state.snowfall_stopped.store(!current, Ordering::Relaxed);
        return true;
    }

    // Check clear snow button
    let cr = clear_btn_rect();
    if x >= cr.left && x <= cr.right && y >= cr.top && y <= cr.bottom {
        state.clear_requested.store(true, Ordering::Relaxed);
        return true;
    }

    // Check update button
    let ur = update_btn_rect();
    if x >= ur.left && x <= ur.right && y >= ur.top && y <= ur.bottom {
        let update_state = state.update_state.load(Ordering::Relaxed);
        let installed = super::self_update::is_installed();
        if update_state == crate::update::STATE_DOWNLOADING {
            // Already on its way.
        } else if update_state == crate::update::STATE_AVAILABLE && installed {
            let tag = state
                .update_tag
                .lock()
                .map(|l| l.clone())
                .unwrap_or_default();
            super::self_update::start(state, tag, repaint_settings);
        } else if update_state == crate::update::STATE_AVAILABLE
            || update_state == crate::update::STATE_UPDATE_FAILED
        {
            if update_state == crate::update::STATE_UPDATE_FAILED {
                // Once the page is open, the button offers a new check, and with it another try.
                state
                    .update_state
                    .store(crate::update::STATE_IDLE, Ordering::Release);
            }
            unsafe {
                let _ = windows::Win32::UI::Shell::ShellExecuteW(
                    HWND(std::ptr::null_mut()),
                    windows::core::w!("open"),
                    windows::core::w!("https://github.com/Tomjerri1/Snowfall/releases/latest"),
                    windows::core::PCWSTR::null(),
                    windows::core::PCWSTR::null(),
                    windows::Win32::UI::WindowsAndMessaging::SW_SHOW,
                );
            }
        } else if update_state != crate::update::STATE_CHECKING {
            crate::update::start_check(state, repaint_settings);
        }
        return true;
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slider_is_taken_by_the_edge_of_its_thumb() {
        use crate::ui_skin::THUMB_SIZE;
        let y = SLIDER_TOPS[1] + 32;
        // The thumb at either end sticks out half its size past the track.
        assert!(hit_test_slider(MARGIN_X + TRACK_WIDTH + THUMB_SIZE / 2, y).is_some());
        assert!(hit_test_slider(MARGIN_X - THUMB_SIZE / 2, y).is_some());
        // A few pixels past the thumb's edge is no longer the thumb.
        assert!(hit_test_slider(MARGIN_X + TRACK_WIDTH + THUMB_SIZE / 2 + 5, y).is_none());
        // Nor is the label above the track.
        assert!(hit_test_slider(MARGIN_X + 40, SLIDER_TOPS[1] + 12).is_none());
        let state = AppState::new();
        state.opacity.store(100, Ordering::Relaxed);
        assert_eq!(thumb_x(&state, SliderKind::Opacity), MARGIN_X + TRACK_WIDTH);
    }

    #[test]
    fn tile_icons_show_their_state() {
        for kind in [TileKind::Windows, TileKind::Dock, TileKind::Ground] {
            for scale in [1.0, 1.25, 2.0] {
                let on = icon_pixmap(kind, true, scale, 0.0).unwrap();
                let off = icon_pixmap(kind, false, scale, 0.0).unwrap();
                assert_eq!(
                    (on.width(), on.height()),
                    (
                        (40.0f32 * scale).ceil() as u32,
                        (26.0f32 * scale).ceil() as u32
                    )
                );
                // Laid over the tile's glass: transparent around the drawing.
                assert!(on.pixels().iter().any(|p| p.alpha() == 0));
                assert_ne!(on.data(), off.data());
            }
        }
    }

    #[test]
    fn snow_falls_only_on_tiles_that_are_on() {
        for kind in [TileKind::Windows, TileKind::Dock, TileKind::Ground] {
            let at = |on, time| icon_pixmap(kind, on, 1.25, time).unwrap().data().to_vec();
            assert_ne!(at(true, 0.0), at(true, 0.4));
            assert_eq!(at(false, 0.0), at(false, 0.4));
        }
    }

    #[test]
    fn the_window_shrinks_to_fit_a_small_screen() {
        let rect = |w, h| RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        // 1366 x 768 at 125% (taskbar 40 px): the whole layout would not fit.
        let work = rect(1366, 728);
        fit_to(120, &work);
        assert!(fit() < 1.0);
        let (_, h) = window_size(120);
        assert!(h <= 728 - 24, "{h}");
        // A full HD screen at 100% leaves it whole.
        fit_to(96, &rect(1920, 1040));
        assert_eq!(fit(), 1.0);
    }
}
