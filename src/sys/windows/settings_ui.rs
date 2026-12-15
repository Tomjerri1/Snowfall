//! Settings UI module for snowfall configuration window.

use crate::app::{AppState, FPS_AUTO, FPS_CHOICES};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect,
    GetWorldTransform, InvalidateRect, MonitorFromPoint, RoundRect, SelectObject, SetBkMode,
    SetDIBitsToDevice, SetGraphicsMode, SetTextColor, SetWorldTransform, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DEFAULT_QUALITY,
    DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER, FW_BOLD,
    FW_NORMAL, GM_ADVANCED, HGDIOBJ, MONITOR_DEFAULTTOPRIMARY, OUT_DEFAULT_PRECIS, PS_SOLID,
    TRANSPARENT, XFORM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, GetWindowLongPtrW, GetWindowRect,
    IsWindowVisible, KillTimer, LoadCursorW, LoadIconW, RegisterClassW, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, GWLP_USERDATA,
    HWND_TOPMOST, IDC_ARROW, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
    SW_SHOW, WM_CLOSE, WM_CREATE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_SYSMENU,
};

// Layout constants
/// HWND of the settings window, 0 until it is created.
static SETTINGS_HWND: AtomicUsize = AtomicUsize::new(0);

const MARGIN_X: i32 = 20;
const TRACK_WIDTH: i32 = 300;
const SLIDER1_TOP: i32 = 15;
const SLIDER2_TOP: i32 = 80;
const SLIDER3_TOP: i32 = 145;
const ROW_HEIGHT: i32 = 55;
const TRACK_HEIGHT: i32 = 6;
const THUMB_SIZE: i32 = 16;

const ACC_HEADER_TOP: i32 = 210;
const TILES_TOP: i32 = 235;
const TILE_WIDTH: i32 = 90;
const TILE_HEIGHT: i32 = 66;
const TILE_GAP: i32 = 15;

const SWITCH1_TOP: i32 = 315;
const SWITCH2_TOP: i32 = 360;
const SWITCH3_TOP: i32 = 405;
const SWITCH_ROW_HEIGHT: i32 = 35;
const SWITCH_WIDTH: i32 = 44;
const SWITCH_HEIGHT: i32 = 22;

const FPS_TOP: i32 = 455;
const BUTTON_TOP: i32 = 510;
const UPDATE_TOP: i32 = 560;
const CLIENT_WIDTH: i32 = 340;
const CLIENT_HEIGHT: i32 = 615;

#[derive(Clone, Copy, PartialEq)]
enum SliderKind {
    Intensity,
    Opacity,
    Strength,
}

struct SettingsData {
    state: Arc<AppState>,
    dragging: Option<SliderKind>,
}

const WINDOW_STYLE: windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE =
    windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0);
const WINDOW_EX_STYLE: windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE =
    windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0);

const IDENTITY: XFORM = XFORM {
    eM11: 1.0,
    eM12: 0.0,
    eM21: 0.0,
    eM22: 1.0,
    eDx: 0.0,
    eDy: 0.0,
};

/// The layout is drawn in pixels at 100% scaling (96 DPI) and scaled to the window's DPI.
fn scale_for(dpi: u32) -> f32 {
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

/// The window's outer size for a client area of `CLIENT_WIDTH` x `CLIENT_HEIGHT` at 100%, scaled to `dpi`.
fn window_size(dpi: u32) -> (i32, i32) {
    let scale = scale_for(dpi);
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: (CLIENT_WIDTH as f32 * scale).round() as i32,
        bottom: (CLIENT_HEIGHT as f32 * scale).round() as i32,
    };
    // SAFETY: `rect` is a valid RECT; the styles are the window's own.
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut rect, WINDOW_STYLE, false, WINDOW_EX_STYLE, dpi);
    }
    (rect.right - rect.left, rect.bottom - rect.top)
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
    let (w, h) = window_size(primary_dpi());
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut RECT as *mut std::ffi::c_void),
            Default::default(),
        );
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            work.right - w - 12,
            work.bottom - h - 12,
            w,
            h,
            SWP_NOACTIVATE,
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
    // SAFETY: `hwnd` is the settings window.
    let scale = scale_for(unsafe { GetDpiForWindow(hwnd) });
    (
        (x as f32 / scale).round() as i32,
        (y as f32 / scale).round() as i32,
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
                        let tiles = tiles_rect(scale_for(GetDpiForWindow(hwnd)));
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
            let scale = scale_for(GetDpiForWindow(hwnd));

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

            // Background RGB(32,33,36) -> BGR: 0x00242120
            let bg_brush = CreateSolidBrush(COLORREF(0x00242120));
            FillRect(
                mem_dc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: cx,
                    bottom: cy,
                },
                bg_brush,
            );
            let _ = DeleteObject(HGDIOBJ(bg_brush.0));

            // Draw the 100% layout scaled to the window's DPI: shapes, pens and fonts all follow the transform. It
            // also moves the drawn area to the buffer's origin.
            SetGraphicsMode(mem_dc, GM_ADVANCED);
            let _ = SetWorldTransform(
                mem_dc,
                &XFORM {
                    eM11: scale,
                    eM22: scale,
                    eDx: -area.left as f32,
                    eDy: -area.top as f32,
                    ..IDENTITY
                },
            );

            if ptr != 0 {
                let data = &*(ptr as *const SettingsData);
                if tiles_only {
                    // Made once and kept: creating a font each frame costs more than drawing the tiles.
                    static TILE_FONT: AtomicUsize = AtomicUsize::new(0);
                    if TILE_FONT.load(Ordering::Relaxed) == 0 {
                        TILE_FONT.store(normal_font().0 as usize, Ordering::Relaxed);
                    }
                    let font = HGDIOBJ(TILE_FONT.load(Ordering::Relaxed) as *mut std::ffi::c_void);
                    let old_font = SelectObject(mem_dc, font);
                    let _ = SetBkMode(mem_dc, TRANSPARENT);
                    draw_tiles(mem_dc, &data.state, font);
                    SelectObject(mem_dc, old_font);
                } else {
                    draw_content(mem_dc, &data.state);
                }
            }
            // BitBlt reads the source in its logical units: copy the pixels one to one, untransformed.
            let _ = SetWorldTransform(mem_dc, &IDENTITY);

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
            if ptr != 0 {
                let data = &mut *(ptr as *mut SettingsData);
                if let Some(slider) = hit_test_slider(x, y) {
                    data.dragging = Some(slider);
                    let _ = SetCapture(hwnd);
                    update_slider_from_mouse(data, slider, x);
                    let _ = InvalidateRect(hwnd, None, false);
                } else if handle_click(&data.state, x, y) {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                let data = &mut *(ptr as *mut SettingsData);
                if let Some(slider) = data.dragging {
                    let (x, _) = layout_point(hwnd, lparam);
                    update_slider_from_mouse(data, slider, x);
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
                if data.dragging.is_some() {
                    data.dragging = None;
                    let _ = ReleaseCapture();
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            // Moved to a monitor with another scaling: keep the client area the same at the new DPI, where Windows
            // suggests.
            let (w, h) = window_size((wparam.0 & 0xFFFF) as u32);
            let suggested = &*(lparam.0 as *const RECT);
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
fn fps_btn_rect(fps: usize) -> RECT {
    let idx = FPS_CHOICES.iter().position(|&f| f == fps).unwrap_or(1) as i32;
    let x = 120 + (idx * 52);
    RECT {
        left: x,
        top: FPS_TOP,
        right: x + 48,
        bottom: FPS_TOP + 40,
    }
}

fn pause_btn_rect() -> RECT {
    RECT {
        left: 20,
        top: BUTTON_TOP,
        right: 113,
        bottom: BUTTON_TOP + 40,
    }
}

fn stop_btn_rect() -> RECT {
    RECT {
        left: 123,
        top: BUTTON_TOP,
        right: 217,
        bottom: BUTTON_TOP + 40,
    }
}

fn clear_btn_rect() -> RECT {
    RECT {
        left: 227,
        top: BUTTON_TOP,
        right: 320,
        bottom: BUTTON_TOP + 40,
    }
}

fn update_btn_rect() -> RECT {
    RECT {
        left: 180,
        top: UPDATE_TOP,
        right: 320,
        bottom: UPDATE_TOP + 34,
    }
}

fn hit_test_slider(x: i32, y: i32) -> Option<SliderKind> {
    if (MARGIN_X..=MARGIN_X + TRACK_WIDTH).contains(&x) {
        if (SLIDER1_TOP..SLIDER1_TOP + ROW_HEIGHT).contains(&y) {
            return Some(SliderKind::Intensity);
        }
        if (SLIDER2_TOP..SLIDER2_TOP + ROW_HEIGHT).contains(&y) {
            return Some(SliderKind::Opacity);
        }
        if (SLIDER3_TOP..SLIDER3_TOP + ROW_HEIGHT).contains(&y) {
            return Some(SliderKind::Strength);
        }
    }
    None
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

unsafe fn draw_slider(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    title: &str,
    value_str: &str,
    row_top: i32,
    min_val: f32,
    max_val: f32,
    current_val: f32,
) {
    let track_left = MARGIN_X;
    let track_right = MARGIN_X + TRACK_WIDTH;
    let track_y = row_top + 32;

    // 1. Label above (title left, value right)
    let mut title_rc = RECT {
        left: MARGIN_X,
        top: row_top + 5,
        right: MARGIN_X + 150,
        bottom: row_top + 25,
    };
    let _ = SetTextColor(hdc, COLORREF(0x00DEDEDE));
    draw_text_str(
        hdc,
        title,
        &mut title_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    let mut val_rc = RECT {
        left: MARGIN_X + 150,
        top: row_top + 5,
        right: MARGIN_X + TRACK_WIDTH,
        bottom: row_top + 25,
    };
    let _ = SetTextColor(hdc, COLORREF(0x007C8084));
    draw_text_str(
        hdc,
        value_str,
        &mut val_rc,
        DRAW_TEXT_FORMAT(2) | DT_VCENTER | DT_SINGLELINE,
    );

    // 2. Track (6 px high rounded track, RGB 70,72,78 -> BGR 0x004E4846)
    let track_brush = CreateSolidBrush(COLORREF(0x004E4846));
    let old_brush = SelectObject(hdc, HGDIOBJ(track_brush.0));
    let _ = RoundRect(
        hdc,
        track_left,
        track_y,
        track_right,
        track_y + TRACK_HEIGHT,
        TRACK_HEIGHT,
        TRACK_HEIGHT,
    );
    SelectObject(hdc, old_brush);
    let _ = DeleteObject(HGDIOBJ(track_brush.0));

    // 3. Filled part (RGB 120,170,255 -> BGR 0x00FFAA78)
    let ratio = ((current_val - min_val) / (max_val - min_val)).clamp(0.0, 1.0);
    let thumb_x = track_left as f32 + ratio * TRACK_WIDTH as f32;
    let fill_right = (thumb_x as i32).clamp(track_left, track_right);

    if fill_right > track_left {
        let fill_brush = CreateSolidBrush(COLORREF(0x00FFAA78));
        let old_brush2 = SelectObject(hdc, HGDIOBJ(fill_brush.0));
        let _ = RoundRect(
            hdc,
            track_left,
            track_y,
            fill_right,
            track_y + TRACK_HEIGHT,
            TRACK_HEIGHT,
            TRACK_HEIGHT,
        );
        SelectObject(hdc, old_brush2);
        let _ = DeleteObject(HGDIOBJ(fill_brush.0));
    }

    // 4. Round white thumb (16 px)
    let thumb_radius = THUMB_SIZE / 2;
    let thumb_cx = thumb_x as i32;
    let thumb_cy = track_y + TRACK_HEIGHT / 2;
    let thumb_left = thumb_cx - thumb_radius;
    let thumb_right = thumb_cx + thumb_radius;
    let thumb_top = thumb_cy - thumb_radius;
    let thumb_bottom = thumb_cy + thumb_radius;

    let white_brush = CreateSolidBrush(COLORREF(0x00FFFFFF));
    let old_brush3 = SelectObject(hdc, HGDIOBJ(white_brush.0));
    let _ = Ellipse(hdc, thumb_left, thumb_top, thumb_right, thumb_bottom);
    SelectObject(hdc, old_brush3);
    let _ = DeleteObject(HGDIOBJ(white_brush.0));
}

/// What a surface tile shows.
#[derive(Clone, Copy, PartialEq, Debug)]
enum TileKind {
    Windows,
    Dock,
    Ground,
}

/// Redraws the tiles while one is on, so the snow on its icon falls (15 frames a second).
const ANIMATION_TIMER: usize = 2;

/// The Accumulate tiles' area in client pixels at `scale`.
fn tiles_rect(scale: f32) -> RECT {
    let device = |v: i32| (v as f32 * scale).round() as i32;
    RECT {
        left: device(MARGIN_X),
        top: device(TILES_TOP),
        right: device(MARGIN_X + 3 * TILE_WIDTH + 2 * TILE_GAP) + 1,
        bottom: device(TILES_TOP + TILE_HEIGHT) + 1,
    }
}

/// Size of a tile's icon in the 100% layout.
const ICON_WIDTH: f32 = 40.0;
const ICON_HEIGHT: f32 = 26.0;
/// The tile's background, RGB(45,46,50): the icon is drawn on it, so it needs no transparency.
const TILE_BG: (u8, u8, u8) = (45, 46, 50);

/// A snow cap lying on the edge `y` from `x0` to `x1`: a few soft lumps up to `height` above it, reaching a little
/// below the edge so it covers it.
fn snow_cap(pb: &mut tiny_skia::PathBuilder, x0: f32, x1: f32, y: f32, height: f32) {
    let lumps = [0.85, 1.0, 0.7];
    let step = (x1 - x0) / lumps.len() as f32;
    pb.move_to(x0, y + 0.8);
    pb.quad_to(
        x0 - 0.4,
        y - height * 0.5,
        x0 + step * 0.3,
        y - height * lumps[0] * 0.8,
    );
    for (i, lump) in lumps.iter().enumerate() {
        let mid = x0 + step * (i as f32 + 0.5);
        let end = if i + 1 == lumps.len() {
            x1 - step * 0.3
        } else {
            x0 + step * (i as f32 + 1.0)
        };
        let end_y = if i + 1 == lumps.len() {
            y - height * lump * 0.8
        } else {
            y - height * lumps[i + 1].min(*lump) * 0.75
        };
        pb.quad_to(mid, y - height * lump * 1.25, end, end_y);
    }
    pb.quad_to(x1 + 0.4, y - height * 0.5, x1, y + 0.8);
    pb.close();
}

/// The icon of a surface tile at `scale` (DPI / 96), as top-down opaque BGRA pixels with their width and height.
/// It shows where the snow lies: on a window's top edge, on the taskbar, or along the bottom of the screen.
/// Falling flakes on a tile's icon: (x, phase 0..1, speed in px/s), and the band (top, bottom) they fall through.
/// They fall into the snow, which is drawn over them.
fn icon_flakes(kind: TileKind) -> (&'static [(f32, f32, f32)], f32, f32) {
    match kind {
        TileKind::Windows => (
            &[(11.0, 0.55, 4.0), (19.0, 0.1, 5.0), (28.0, 0.8, 4.5)],
            -1.5,
            8.0,
        ),
        TileKind::Dock => (
            &[
                (10.0, 0.35, 6.0),
                (16.5, 0.85, 7.5),
                (23.0, 0.05, 6.5),
                (29.5, 0.6, 7.0),
            ],
            2.5,
            19.5,
        ),
        TileKind::Ground => (
            &[
                (10.0, 0.4, 6.5),
                (16.5, 0.75, 7.0),
                (23.0, 0.15, 6.0),
                (29.5, 0.55, 7.5),
            ],
            2.5,
            19.0,
        ),
    }
}

/// Seconds since the first call, for the icons' snowfall.
fn animation_time() -> f32 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    // Wrapped so the f32 keeps its precision however long Snowfall runs.
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs_f32()
        % 3600.0
}

/// `time` (seconds) moves the falling flakes of a tile that is on; a tile that is off shows them still.
fn tile_icon_pixels(
    kind: TileKind,
    on: bool,
    scale: f32,
    time: f32,
) -> Option<(Vec<u8>, u32, u32)> {
    use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

    let width = (ICON_WIDTH * scale).ceil() as u32;
    let height = (ICON_HEIGHT * scale).ceil() as u32;
    let mut pixmap = Pixmap::new(width, height)?;
    pixmap.fill(Color::from_rgba8(TILE_BG.0, TILE_BG.1, TILE_BG.2, 255));
    let transform = Transform::from_scale(scale, scale);

    let rgb = |r, g, b| {
        let mut paint = Paint::default();
        paint.set_color_rgba8(r, g, b, 255);
        paint.anti_alias = true;
        paint
    };
    // Lit when the surface collects snow, dimmed when it does not.
    let snow_rgb = if on {
        (0xFF, 0xFF, 0xFF)
    } else {
        (0x8E, 0x91, 0x97)
    };
    let (frame, fill, accent) = if on {
        (
            rgb(0xE8, 0xEA, 0xED),
            rgb(0x3A, 0x3E, 0x47),
            rgb(0x78, 0xAA, 0xFF),
        )
    } else {
        (
            rgb(0x6E, 0x71, 0x77),
            rgb(0x34, 0x35, 0x3A),
            rgb(0x58, 0x5B, 0x61),
        )
    };
    let snow = rgb(snow_rgb.0, snow_rgb.1, snow_rgb.2);
    let stroke = Stroke {
        width: 1.3,
        ..Default::default()
    };
    let rounded = |l: f32, t: f32, r: f32, b: f32, radius: f32| {
        let mut pb = PathBuilder::new();
        pb.move_to(l + radius, t);
        pb.line_to(r - radius, t);
        pb.quad_to(r, t, r, t + radius);
        pb.line_to(r, b - radius);
        pb.quad_to(r, b, r - radius, b);
        pb.line_to(l + radius, b);
        pb.quad_to(l, b, l, b - radius);
        pb.line_to(l, t + radius);
        pb.quad_to(l, t, l + radius, t);
        pb.close();
        pb.finish()
    };
    let fill_rect = |pixmap: &mut Pixmap, l: f32, t: f32, r: f32, b: f32, paint: &Paint| {
        if let Some(rect) = Rect::from_ltrb(l, t, r, b) {
            pixmap.fill_rect(rect, paint, transform, None);
        }
    };
    let flakes = |pixmap: &mut Pixmap| {
        let (list, top, bottom) = icon_flakes(kind);
        let span = bottom - top;
        let t = if on { time } else { 0.0 };
        for &(x, phase, speed) in list {
            let y = top + (phase * span + t * speed) % span;
            let x = x + (t * 1.3 + phase * std::f32::consts::TAU).sin() * 0.8;
            // Fades in at the top of its band instead of popping up.
            let mut paint = Paint::default();
            let alpha = ((y - top) / 2.0).clamp(0.0, 1.0);
            paint.set_color_rgba8(snow_rgb.0, snow_rgb.1, snow_rgb.2, (alpha * 255.0) as u8);
            if let Some(dot) = PathBuilder::from_circle(x, y, 1.0) {
                pixmap.fill_path(&dot, &paint, FillRule::Winding, transform, None);
            }
        }
    };

    match kind {
        TileKind::Windows => {
            // An app window with its title bar, snow on its top edge.
            flakes(&mut pixmap);
            let body = rounded(7.0, 9.0, 33.0, 25.0, 2.0)?;
            pixmap.fill_path(&body, &fill, FillRule::Winding, transform, None);
            fill_rect(&mut pixmap, 7.5, 9.5, 32.5, 14.0, &accent);
            pixmap.stroke_path(&body, &frame, &stroke, transform, None);
            let mut pb = PathBuilder::new();
            snow_cap(&mut pb, 6.0, 34.0, 9.0, 3.5);
            pixmap.fill_path(&pb.finish()?, &snow, FillRule::Winding, transform, None);
        }
        TileKind::Dock | TileKind::Ground => {
            // A screen; the dock has a taskbar along its bottom with snow on it, the ground has drifts.
            let screen = rounded(4.0, 1.5, 36.0, 25.0, 2.0)?;
            pixmap.fill_path(&screen, &fill, FillRule::Winding, transform, None);
            flakes(&mut pixmap);
            let mut pb = PathBuilder::new();
            if kind == TileKind::Dock {
                fill_rect(&mut pixmap, 4.5, 20.5, 35.5, 24.5, &accent);
                for x in [15.0, 19.0, 23.0] {
                    fill_rect(&mut pixmap, x, 21.6, x + 2.2, 23.6, &fill);
                }
                snow_cap(&mut pb, 5.5, 34.5, 20.5, 3.5);
            } else {
                pb.move_to(4.6, 24.5);
                pb.line_to(4.6, 21.0);
                pb.quad_to(9.0, 15.5, 14.5, 19.0);
                pb.quad_to(18.5, 21.5, 23.0, 19.5);
                pb.quad_to(29.0, 16.0, 35.4, 20.0);
                pb.line_to(35.4, 24.5);
                pb.close();
            }
            pixmap.fill_path(&pb.finish()?, &snow, FillRule::Winding, transform, None);
            pixmap.stroke_path(&screen, &frame, &stroke, transform, None);
        }
    }

    // tiny-skia gives RGBA; a DIB wants BGRA. The pixmap is opaque, so premultiplying changes nothing.
    let mut pixels = pixmap.take();
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Some((pixels, width, height))
}

/// Draws a tile's icon with its top-left corner at (`left`, `top`) in the 100% layout. The icon is rendered for the
/// DC's scale and copied one to one, so it stays sharp at any DPI.
unsafe fn draw_tile_icon(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    kind: TileKind,
    on: bool,
    left: i32,
    top: i32,
) {
    let mut transform = IDENTITY;
    let _ = GetWorldTransform(hdc, &mut transform);
    let scale = transform.eM11;
    let Some((pixels, width, height)) = tile_icon_pixels(kind, on, scale, animation_time()) else {
        return;
    };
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
    let _ = SetWorldTransform(hdc, &IDENTITY);
    SetDIBitsToDevice(
        hdc,
        (left as f32 * scale + transform.eDx).round() as i32,
        (top as f32 * scale + transform.eDy).round() as i32,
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
    let _ = SetWorldTransform(hdc, &transform);
}

unsafe fn draw_tile(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    title: &str,
    is_on: bool,
    left: i32,
    top: i32,
    hfont_normal: windows::Win32::Graphics::Gdi::HGDIOBJ,
    tile_kind: TileKind,
) {
    let right = left + TILE_WIDTH;
    let bottom = top + TILE_HEIGHT;

    // Background brush: RGB(45,46,50) -> BGR 0x00322E2D
    let bg_brush = CreateSolidBrush(COLORREF(0x00322E2D));
    let border_color = if is_on {
        COLORREF(0x00FFAA78)
    } else {
        COLORREF(0x008A8482)
    };
    let pen = CreatePen(PS_SOLID, 1, border_color);

    let old_brush = SelectObject(hdc, HGDIOBJ(bg_brush.0));
    let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));

    let _ = RoundRect(hdc, left, top, right, bottom, 8, 8);

    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
    let _ = DeleteObject(HGDIOBJ(pen.0));
    let _ = DeleteObject(HGDIOBJ(bg_brush.0));

    // Icon and label color
    let fg_color = if is_on {
        COLORREF(0x00FFFFFF)
    } else {
        COLORREF(0x008A8482)
    };
    draw_tile_icon(hdc, tile_kind, is_on, left + 25, top + 6);

    // Label at bottom
    let mut label_rc = RECT {
        left: left + 5,
        top: top + 36,
        right: right - 5,
        bottom: bottom - 4,
    };
    let _ = SetTextColor(hdc, fg_color);
    SelectObject(hdc, hfont_normal);
    draw_text_str(
        hdc,
        title,
        &mut label_rc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
}

unsafe fn draw_switch(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    title: &str,
    is_on: bool,
    row_top: i32,
    hfont_normal: windows::Win32::Graphics::Gdi::HGDIOBJ,
) {
    let row_left = MARGIN_X;
    let row_right = MARGIN_X + TRACK_WIDTH;

    // Label on the left
    let mut title_rc = RECT {
        left: row_left,
        top: row_top,
        right: row_left + 220,
        bottom: row_top + SWITCH_ROW_HEIGHT,
    };
    let _ = SetTextColor(hdc, COLORREF(0x00DEDEDE));
    SelectObject(hdc, hfont_normal);
    draw_text_str(
        hdc,
        title,
        &mut title_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    // Pill switch on the right
    let switch_l = row_right - SWITCH_WIDTH;
    let switch_t = row_top + (SWITCH_ROW_HEIGHT - SWITCH_HEIGHT) / 2;
    let switch_r = row_right;
    let switch_b = switch_t + SWITCH_HEIGHT;

    let track_color = if is_on {
        COLORREF(0x00FFAA78)
    } else {
        COLORREF(0x004E4846)
    };
    let track_brush = CreateSolidBrush(track_color);
    let pen_null = CreatePen(PS_SOLID, 1, track_color);
    let old_brush = SelectObject(hdc, HGDIOBJ(track_brush.0));
    let old_pen = SelectObject(hdc, HGDIOBJ(pen_null.0));

    let _ = RoundRect(
        hdc,
        switch_l,
        switch_t,
        switch_r,
        switch_b,
        SWITCH_HEIGHT,
        SWITCH_HEIGHT,
    );

    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
    let _ = DeleteObject(HGDIOBJ(pen_null.0));
    let _ = DeleteObject(HGDIOBJ(track_brush.0));

    // White round knob
    let knob_size = SWITCH_HEIGHT - 4;
    let knob_t = switch_t + 2;
    let knob_l = if is_on {
        switch_r - 2 - knob_size
    } else {
        switch_l + 2
    };
    let knob_r = knob_l + knob_size;
    let knob_b = knob_t + knob_size;

    let white_brush = CreateSolidBrush(COLORREF(0x00FFFFFF));
    let old_brush2 = SelectObject(hdc, HGDIOBJ(white_brush.0));
    let _ = Ellipse(hdc, knob_l, knob_t, knob_r, knob_b);
    SelectObject(hdc, old_brush2);
    let _ = DeleteObject(HGDIOBJ(white_brush.0));
}

/// The three Accumulate tiles.
unsafe fn draw_tiles(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    state: &AppState,
    hfont_normal: HGDIOBJ,
) {
    // Accumulate tiles
    let acc_w = state.acc_windows.load(Ordering::Relaxed);
    let acc_d = state.acc_dock.load(Ordering::Relaxed);
    let acc_g = state.acc_ground.load(Ordering::Relaxed);

    let t0_l = MARGIN_X;
    let t1_l = t0_l + TILE_WIDTH + TILE_GAP;
    let t2_l = t1_l + TILE_WIDTH + TILE_GAP;

    draw_tile(
        hdc,
        "Windows",
        acc_w,
        t0_l,
        TILES_TOP,
        hfont_normal,
        TileKind::Windows,
    );
    draw_tile(
        hdc,
        "Dock",
        acc_d,
        t1_l,
        TILES_TOP,
        hfont_normal,
        TileKind::Dock,
    );
    draw_tile(
        hdc,
        "Ground",
        acc_g,
        t2_l,
        TILES_TOP,
        hfont_normal,
        TileKind::Ground,
    );
}

/// The label font of the settings window, 15 px Segoe UI at 100%.
unsafe fn normal_font() -> windows::Win32::Graphics::Gdi::HFONT {
    CreateFontW(
        15,
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        DEFAULT_QUALITY.0 as u32,
        DEFAULT_PITCH.0 as u32,
        windows::core::w!("Segoe UI"),
    )
}

unsafe fn draw_content(hdc: windows::Win32::Graphics::Gdi::HDC, state: &AppState) {
    let hfont_normal = CreateFontW(
        15,
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        DEFAULT_QUALITY.0 as u32,
        DEFAULT_PITCH.0 as u32,
        windows::core::w!("Segoe UI"),
    );
    let hfont_bold = CreateFontW(
        15,
        0,
        0,
        0,
        FW_BOLD.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        DEFAULT_QUALITY.0 as u32,
        DEFAULT_PITCH.0 as u32,
        windows::core::w!("Segoe UI"),
    );
    let old_font = SelectObject(hdc, HGDIOBJ(hfont_normal.0));
    let _ = SetBkMode(hdc, TRANSPARENT);

    // Draw Intensity slider
    let target_flakes = state.target_flakes.load(Ordering::Relaxed) as f32;
    let intensity_pct = ((target_flakes - 50.0) * 100.0 / 2950.0).round() as usize;
    let intensity_str = format!("{}%", intensity_pct);
    draw_slider(
        hdc,
        "Intensity",
        &intensity_str,
        SLIDER1_TOP,
        50.0,
        3000.0,
        target_flakes,
    );

    // Draw Opacity slider
    let opacity = state.opacity.load(Ordering::Relaxed) as f32;
    let opacity_str = format!("{}%", opacity as usize);
    draw_slider(
        hdc,
        "Opacity",
        &opacity_str,
        SLIDER2_TOP,
        10.0,
        100.0,
        opacity,
    );

    // Draw Strength slider
    let strength = state.strength.load(Ordering::Relaxed) as f32;
    let strength_str = format!("{}%", strength as usize);
    draw_slider(
        hdc,
        "Strength",
        &strength_str,
        SLIDER3_TOP,
        25.0,
        200.0,
        strength,
    );

    // Accumulate header
    let mut acc_header_rc = RECT {
        left: MARGIN_X,
        top: ACC_HEADER_TOP,
        right: MARGIN_X + TRACK_WIDTH,
        bottom: ACC_HEADER_TOP + 20,
    };
    let _ = SetTextColor(hdc, COLORREF(0x00DEDEDE));
    SelectObject(hdc, HGDIOBJ(hfont_bold.0));
    draw_text_str(
        hdc,
        "Accumulate",
        &mut acc_header_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    draw_tiles(hdc, state, HGDIOBJ(hfont_normal.0));

    // Height limit switch
    let height_lmt = state.height_limit.load(Ordering::Relaxed);
    draw_switch(
        hdc,
        "Height limit",
        height_lmt,
        SWITCH1_TOP,
        HGDIOBJ(hfont_normal.0),
    );

    // Mouse pushes snow switch
    let mouse_flk = state.mouse_flakes.load(Ordering::Relaxed);
    draw_switch(
        hdc,
        "Mouse pushes snow",
        mouse_flk,
        SWITCH2_TOP,
        HGDIOBJ(hfont_normal.0),
    );

    // Autostart switch: read from the registry, where the installer may have set it too.
    draw_switch(
        hdc,
        "Autostart",
        super::autostart::is_enabled(),
        SWITCH3_TOP,
        HGDIOBJ(hfont_normal.0),
    );

    // Frame rate row label
    let _ = SetTextColor(hdc, COLORREF(0x00DEDEDE));
    let mut rc_fps = RECT {
        left: 20,
        top: FPS_TOP,
        right: 118,
        bottom: FPS_TOP + 40,
    };
    SelectObject(hdc, HGDIOBJ(hfont_normal.0));
    draw_text_str(
        hdc,
        "Frame rate",
        &mut rc_fps,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    let current_fps = state.target_fps.load(Ordering::Relaxed);
    for fps in FPS_CHOICES {
        let r = fps_btn_rect(fps);
        let active = current_fps == fps;
        let bg_color = if active {
            COLORREF(0x00F48442)
        } else {
            COLORREF(0x003A3D41)
        };
        let brush = CreateSolidBrush(bg_color);
        let mut r_sys = r;
        FillRect(hdc, &r_sys, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));

        let _ = SetTextColor(hdc, COLORREF(0x00FFFFFF));
        let text_str = match fps {
            20 => "20",
            30 => "30",
            60 => "60",
            FPS_AUTO => "Auto",
            _ => "?",
        };
        draw_text_str(
            hdc,
            text_str,
            &mut r_sys,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }

    // Pause / Resume button
    let is_paused = state.paused.load(Ordering::Relaxed);
    let pause_r = pause_btn_rect();
    let p_brush = CreateSolidBrush(COLORREF(0x003A3D41));
    let mut p_sys = pause_r;
    FillRect(hdc, &p_sys, p_brush);
    let _ = DeleteObject(HGDIOBJ(p_brush.0));
    let _ = SetTextColor(hdc, COLORREF(0x00FFFFFF));
    let pause_str = if is_paused { "Resume" } else { "Pause" };
    draw_text_str(
        hdc,
        pause_str,
        &mut p_sys,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    // Stop / Start snowfall button
    let is_stopped = state.snowfall_stopped.load(Ordering::Relaxed);
    let stop_r = stop_btn_rect();
    let s_brush = CreateSolidBrush(COLORREF(0x003A3D41));
    let mut s_sys = stop_r;
    FillRect(hdc, &s_sys, s_brush);
    let _ = DeleteObject(HGDIOBJ(s_brush.0));
    let _ = SetTextColor(hdc, COLORREF(0x00FFFFFF));
    let stop_str = if is_stopped { "Start" } else { "Stop" };
    draw_text_str(
        hdc,
        stop_str,
        &mut s_sys,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    // Clear snow button
    let clear_r = clear_btn_rect();
    let c_brush = CreateSolidBrush(COLORREF(0x003A3D41));
    let mut c_sys = clear_r;
    FillRect(hdc, &c_sys, c_brush);
    let _ = DeleteObject(HGDIOBJ(c_brush.0));
    let _ = SetTextColor(hdc, COLORREF(0x00FFFFFF));
    draw_text_str(
        hdc,
        "Clear",
        &mut c_sys,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    // Update row
    let hfont_small = CreateFontW(
        12,
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        DEFAULT_QUALITY.0 as u32,
        DEFAULT_PITCH.0 as u32,
        windows::core::w!("Segoe UI"),
    );

    let mut ver_rc = RECT {
        left: MARGIN_X,
        top: UPDATE_TOP,
        right: 170,
        bottom: UPDATE_TOP + 17,
    };
    let _ = SetTextColor(hdc, COLORREF(0x008A8482));
    SelectObject(hdc, hfont_normal);
    let ver_str = format!("Snowfall v{}", env!("CARGO_PKG_VERSION"));
    draw_text_str(
        hdc,
        &ver_str,
        &mut ver_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    let mut status_rc = RECT {
        left: MARGIN_X,
        top: UPDATE_TOP + 18,
        right: 170,
        bottom: UPDATE_TOP + 34,
    };
    let update_state_val = state.update_state.load(Ordering::Relaxed);
    let status_str = match update_state_val {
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
        _ => "".to_string(),
    };
    if !status_str.is_empty() {
        SelectObject(hdc, hfont_small);
        draw_text_str(
            hdc,
            &status_str,
            &mut status_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
    }

    let update_r = update_btn_rect();
    let u_brush = CreateSolidBrush(COLORREF(0x003A3D41));
    let mut u_sys = update_r;
    FillRect(hdc, &u_sys, u_brush);
    let _ = DeleteObject(HGDIOBJ(u_brush.0));
    let _ = SetTextColor(hdc, COLORREF(0x00FFFFFF));
    let update_btn_str = match update_state_val {
        // An installed copy updates itself; one unpacked from the zip opens the release page.
        3 if super::self_update::is_installed() => "Update now",
        3 => "Download update",
        crate::update::STATE_DOWNLOADING => "Downloading...",
        crate::update::STATE_UPDATE_FAILED => "Open download page",
        _ => "Check for updates",
    };
    SelectObject(hdc, hfont_normal);
    draw_text_str(
        hdc,
        update_btn_str,
        &mut u_sys,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    let _ = DeleteObject(HGDIOBJ(hfont_small.0));

    SelectObject(hdc, old_font);
    let _ = DeleteObject(HGDIOBJ(hfont_normal.0));
    let _ = DeleteObject(HGDIOBJ(hfont_bold.0));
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
    if (MARGIN_X..=MARGIN_X + TRACK_WIDTH).contains(&x) {
        if (SWITCH1_TOP..=SWITCH1_TOP + SWITCH_ROW_HEIGHT).contains(&y) {
            let cur = state.height_limit.load(Ordering::Relaxed);
            state.height_limit.store(!cur, Ordering::Relaxed);
            return true;
        }
        if (SWITCH2_TOP..=SWITCH2_TOP + SWITCH_ROW_HEIGHT).contains(&y) {
            let cur = state.mouse_flakes.load(Ordering::Relaxed);
            state.mouse_flakes.store(!cur, Ordering::Relaxed);
            return true;
        }
        if (SWITCH3_TOP..=SWITCH3_TOP + SWITCH_ROW_HEIGHT).contains(&y) {
            super::autostart::set_enabled(!super::autostart::is_enabled());
            return true;
        }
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
    fn tile_icons_are_opaque_and_show_their_state() {
        for kind in [TileKind::Windows, TileKind::Dock, TileKind::Ground] {
            for scale in [1.0, 1.25, 2.0] {
                let (on, w, h) = tile_icon_pixels(kind, true, scale, 0.0).unwrap();
                let (off, ..) = tile_icon_pixels(kind, false, scale, 0.0).unwrap();
                assert_eq!(
                    (w, h),
                    ((40.0 * scale).ceil() as u32, (26.0 * scale).ceil() as u32)
                );
                assert_eq!(on.len(), (w * h * 4) as usize);
                // Drawn on the tile's own background, so it needs no transparency.
                assert!(on.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
                assert_ne!(on, off);
            }
        }
    }

    #[test]
    fn snow_falls_only_on_tiles_that_are_on() {
        for kind in [TileKind::Windows, TileKind::Dock, TileKind::Ground] {
            let at = |on, time| tile_icon_pixels(kind, on, 1.25, time).unwrap().0;
            assert_ne!(at(true, 0.0), at(true, 0.4));
            assert_eq!(at(false, 0.0), at(false, 0.4));
        }
    }
}
