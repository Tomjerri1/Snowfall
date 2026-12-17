//! The settings window of Linux and macOS: the same layout, controls and colours as the Windows one
//! (`sys/windows/settings_ui.rs`, drawn with GDI), drawn here with tiny-skia, text with `ab_glyph` from a system font.
//! The platform shows the pixels in a window, passes the mouse in, and does what needs the OS (autostart, the
//! update, opening a web page) through `Actions`.

use crate::app::{AppState, FPS_AUTO, FPS_CHOICES};
use crate::tile_icons::{icon_pixmap, TileKind};
use crate::update;
use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Transform};

// The layout, in pixels at 100% scaling: the same numbers as the Windows settings window.
const MARGIN_X: i32 = 20;
const TRACK_WIDTH: i32 = 300;
const SLIDER_TOPS: [i32; 3] = [15, 80, 145];
const ROW_HEIGHT: i32 = 55;
const TRACK_HEIGHT: i32 = 6;
const THUMB_SIZE: i32 = 16;
/// How far from the track's ends, and from the thumb's centre, a press still takes the slider: the thumb sticks out
/// half its size past the track at either end. One pixel more than the thumb covers, for rounding at odd scalings.
const GRAB: i32 = THUMB_SIZE / 2 + 1;
const ACC_HEADER_TOP: i32 = 210;
const TILES_TOP: i32 = 235;
const TILE_WIDTH: i32 = 90;
const TILE_HEIGHT: i32 = 66;
const TILE_GAP: i32 = 15;
const SWITCH_TOPS: [i32; 3] = [315, 360, 405];
const SWITCH_ROW_HEIGHT: i32 = 35;
const SWITCH_WIDTH: i32 = 44;
const SWITCH_HEIGHT: i32 = 22;
const FPS_TOP: i32 = 455;
const BUTTON_TOP: i32 = 510;
const UPDATE_TOP: i32 = 560;
/// Size of the window's content at 100% scaling.
pub const CLIENT_WIDTH: i32 = 340;
pub const CLIENT_HEIGHT: i32 = 615;

const RELEASES_URL: &str = "https://github.com/Tomjerri1/Snowfall/releases/latest";

type Rgb = (u8, u8, u8);
const BACKGROUND: Rgb = (0x20, 0x21, 0x24);
const TEXT: Rgb = (0xDE, 0xDE, 0xDE);
const DIM_TEXT: Rgb = (0x84, 0x80, 0x7C);
const MUTED: Rgb = (0x82, 0x84, 0x8A);
const WHITE: Rgb = (0xFF, 0xFF, 0xFF);
const ACCENT: Rgb = (0x78, 0xAA, 0xFF);
const TRACK: Rgb = (0x46, 0x48, 0x4E);
const BUTTON: Rgb = (0x41, 0x3D, 0x3A);
const ACTIVE_BUTTON: Rgb = (0x42, 0x84, 0xF4);
const TILE: Rgb = (0x2D, 0x2E, 0x32);

/// What the settings window needs from the OS.
pub struct Actions {
    /// Whether Snowfall starts at login.
    pub autostart: fn() -> bool,
    /// Switches starting at login on or off.
    pub set_autostart: fn(bool) -> bool,
    /// Downloads and installs release `tag`, then restarts (see `update::start_check` for the check before it).
    pub start_update: fn(&Arc<AppState>, String),
    /// Opens a web page in the browser. Returns whether the browser could be started.
    pub open_url: fn(&str) -> bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Slider {
    Intensity,
    Opacity,
    Strength,
}

/// The regular and bold UI font. Either may be missing; text drawn with a missing font is left out.
pub struct Fonts {
    regular: Option<FontVec>,
    bold: Option<FontVec>,
}

impl Fonts {
    /// The system's UI font: San Francisco on macOS, fontconfig's `sans-serif` (DejaVu Sans, Noto Sans, Cantarell,
    /// ...) on Linux. A desktop always has one (GTK and Qt need it); without any, the window's labels are left out,
    /// and this says why.
    pub fn load() -> Self {
        let fonts = Self {
            regular: system_font(false),
            bold: system_font(true),
        };
        if fonts.regular.is_none() {
            eprintln!(
                "snowfall: no UI font found (fontconfig's sans-serif, DejaVu Sans or Liberation Sans): \
                 the settings window shows no labels"
            );
        }
        fonts
    }
}

#[cfg(target_os = "macos")]
fn system_font(bold: bool) -> Option<FontVec> {
    use ab_glyph::VariableFont;
    // San Francisco is a variable font: the bold face is the same file with a heavier weight.
    if let Some(mut font) = font_file("/System/Library/Fonts/SFNS.ttf", 0) {
        if bold {
            font.set_variation(b"wght", 700.0);
        }
        return Some(font);
    }
    font_file("/System/Library/Fonts/Helvetica.ttc", u32::from(bold))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn system_font(bold: bool) -> Option<FontVec> {
    // Asks fontconfig, which knows the desktop's choice, then falls back on common files.
    let pattern = if bold {
        "sans-serif:bold"
    } else {
        "sans-serif"
    };
    let matched = std::process::Command::new("fc-match")
        .args(["-f", "%{file}\n%{index}", pattern])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok());
    if let Some(font) = matched.and_then(|text| {
        let mut lines = text.lines();
        let path = lines.next()?.to_string();
        let index = lines
            .next()
            .and_then(|i| i.trim().parse().ok())
            .unwrap_or(0);
        font_file(&path, index)
    }) {
        return Some(font);
    }
    let candidates: &[&str] = if bold {
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
        ]
    } else {
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        ]
    };
    candidates.iter().find_map(|path| font_file(path, 0))
}

/// Tests render with Segoe UI, as the Windows window does.
#[cfg(not(unix))]
fn system_font(bold: bool) -> Option<FontVec> {
    let file = if bold { "segoeuib.ttf" } else { "segoeui.ttf" };
    font_file(&format!("C:/Windows/Fonts/{file}"), 0)
}

fn font_file(path: &str, index: u32) -> Option<FontVec> {
    FontVec::try_from_vec_and_index(std::fs::read(path).ok()?, index).ok()
}

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Left,
    Center,
    Right,
}

/// Draws onto the window's pixmap in the 100% layout's units, scaled.
struct Canvas<'a> {
    pixmap: &'a mut Pixmap,
    scale: f32,
}

impl Canvas<'_> {
    fn transform(&self) -> Transform {
        Transform::from_scale(self.scale, self.scale)
    }

    fn fill(&mut self, path: Option<tiny_skia::Path>, color: Rgb) {
        let Some(path) = path else { return };
        let mut paint = Paint::default();
        paint.set_color_rgba8(color.0, color.1, color.2, 255);
        let transform = self.transform();
        self.pixmap
            .fill_path(&path, &paint, FillRule::Winding, transform, None);
    }

    fn stroke(&mut self, path: Option<tiny_skia::Path>, color: Rgb, width: f32) {
        let Some(path) = path else { return };
        let mut paint = Paint::default();
        paint.set_color_rgba8(color.0, color.1, color.2, 255);
        let stroke = tiny_skia::Stroke {
            width,
            ..Default::default()
        };
        let transform = self.transform();
        self.pixmap
            .stroke_path(&path, &paint, &stroke, transform, None);
    }

    fn rect(&mut self, l: i32, t: i32, r: i32, b: i32, color: Rgb) {
        let rect = Rect::from_ltrb(l as f32, t as f32, r as f32, b as f32);
        self.fill(rect.map(PathBuilder::from_rect), color);
    }

    fn round_rect(
        &mut self,
        l: f32,
        t: f32,
        r: f32,
        b: f32,
        radius: f32,
    ) -> Option<tiny_skia::Path> {
        let radius = radius.min((r - l) / 2.0).min((b - t) / 2.0);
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
    }

    fn circle(&mut self, cx: f32, cy: f32, radius: f32, color: Rgb) {
        self.fill(PathBuilder::from_circle(cx, cy, radius), color);
    }

    /// One line of `text` in the box (l, t, r, b), centred vertically, like GDI's `DT_SINGLELINE | DT_VCENTER`.
    /// `size` is the font's cell height at 100%, like the height passed to `CreateFontW`.
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        font: Option<&FontVec>,
        text: &str,
        size: f32,
        color: Rgb,
        align: Align,
        (l, t, r, b): (i32, i32, i32, i32),
    ) {
        let Some(font) = font else { return };
        let scale = self.scale;
        let scaled = font.as_scaled(PxScale::from(size * scale));
        let mut width = 0.0;
        let mut previous = None;
        let glyphs: Vec<_> = text
            .chars()
            .map(|c| {
                let id = scaled.glyph_id(c);
                if let Some(prev) = previous {
                    width += scaled.kern(prev, id);
                }
                let x = width;
                width += scaled.h_advance(id);
                previous = Some(id);
                (id, x)
            })
            .collect();
        let (l, t, r, b) = (
            l as f32 * scale,
            t as f32 * scale,
            r as f32 * scale,
            b as f32 * scale,
        );
        let x0 = match align {
            Align::Left => l,
            Align::Center => (l + r - width) / 2.0,
            Align::Right => r - width,
        };
        let baseline = (t + b) / 2.0 + (scaled.ascent() + scaled.descent()) / 2.0;
        let (w, h) = (self.pixmap.width() as i32, self.pixmap.height() as i32);
        let data = self.pixmap.data_mut();
        for (id, x) in glyphs {
            let glyph =
                id.with_scale_and_position(scaled.scale(), ab_glyph::point(x0 + x, baseline));
            let Some(outlined) = font.outline_glyph(glyph) else {
                continue;
            };
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, coverage| {
                let px = bounds.min.x as i32 + gx as i32;
                let py = bounds.min.y as i32 + gy as i32;
                if px < 0 || py < 0 || px >= w || py >= h {
                    return;
                }
                let a = coverage.clamp(0.0, 1.0);
                let i = (py * w + px) as usize * 4;
                // Over an opaque background: plain mixing.
                for (channel, value) in [color.0, color.1, color.2].into_iter().enumerate() {
                    let dst = data[i + channel] as f32;
                    data[i + channel] = (dst + (value as f32 - dst) * a).round() as u8;
                }
            });
        }
    }
}

/// State of the settings window: the slider being dragged and the fonts.
pub struct SettingsView {
    fonts: Fonts,
    /// The slider being dragged, and how far the thumb's centre was from the mouse when it was grabbed.
    dragging: Option<(Slider, i32)>,
}

impl SettingsView {
    pub fn new(fonts: Fonts) -> Self {
        Self {
            fonts,
            dragging: None,
        }
    }

    /// Whether the tiles' snowfall is running, so the window should be redrawn about 15 times a second.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub fn animating(state: &AppState) -> bool {
        state.acc_windows.load(Ordering::Relaxed)
            || state.acc_dock.load(Ordering::Relaxed)
            || state.acc_ground.load(Ordering::Relaxed)
    }

    /// The window's content at `scale` (pixels per 100% pixel), as opaque premultiplied RGBA.
    pub fn render(
        &self,
        state: &AppState,
        actions: &Actions,
        scale: f32,
        time: f32,
    ) -> Option<Pixmap> {
        let width = (CLIENT_WIDTH as f32 * scale).round() as u32;
        let height = (CLIENT_HEIGHT as f32 * scale).round() as u32;
        let mut pixmap = Pixmap::new(width, height)?;
        pixmap.fill(tiny_skia::Color::from_rgba8(
            BACKGROUND.0,
            BACKGROUND.1,
            BACKGROUND.2,
            255,
        ));
        let mut c = Canvas {
            pixmap: &mut pixmap,
            scale,
        };
        let regular = self.fonts.regular.as_ref();
        let bold = self.fonts.bold.as_ref().or(regular);

        // Sliders.
        let flakes = state.target_flakes.load(Ordering::Relaxed) as f32;
        let opacity = state.opacity.load(Ordering::Relaxed) as f32;
        let strength = state.strength.load(Ordering::Relaxed) as f32;
        let sliders = [
            (
                "Intensity",
                ((flakes - 50.0) * 100.0 / 2950.0).round(),
                (50.0, 3000.0, flakes),
            ),
            ("Opacity", opacity, (10.0, 100.0, opacity)),
            ("Strength", strength, (25.0, 200.0, strength)),
        ];
        for ((title, percent, (min, max, value)), top) in sliders.into_iter().zip(SLIDER_TOPS) {
            c.text(
                regular,
                title,
                15.0,
                TEXT,
                Align::Left,
                (MARGIN_X, top + 5, MARGIN_X + 150, top + 25),
            );
            let value_text = format!("{}%", percent as usize);
            c.text(
                regular,
                &value_text,
                15.0,
                DIM_TEXT,
                Align::Right,
                (MARGIN_X + 150, top + 5, MARGIN_X + TRACK_WIDTH, top + 25),
            );
            let track_y = (top + 32) as f32;
            let (left, right) = (MARGIN_X as f32, (MARGIN_X + TRACK_WIDTH) as f32);
            let track = c.round_rect(
                left,
                track_y,
                right,
                track_y + TRACK_HEIGHT as f32,
                TRACK_HEIGHT as f32 / 2.0,
            );
            c.fill(track, TRACK);
            let ratio = ((value - min) / (max - min)).clamp(0.0, 1.0);
            let thumb_x = left + ratio * TRACK_WIDTH as f32;
            if thumb_x > left {
                let fill = c.round_rect(
                    left,
                    track_y,
                    thumb_x,
                    track_y + TRACK_HEIGHT as f32,
                    TRACK_HEIGHT as f32 / 2.0,
                );
                c.fill(fill, ACCENT);
            }
            c.circle(
                thumb_x,
                track_y + TRACK_HEIGHT as f32 / 2.0,
                THUMB_SIZE as f32 / 2.0,
                WHITE,
            );
        }

        // Accumulate tiles.
        c.text(
            bold,
            "Accumulate",
            15.0,
            TEXT,
            Align::Left,
            (
                MARGIN_X,
                ACC_HEADER_TOP,
                MARGIN_X + TRACK_WIDTH,
                ACC_HEADER_TOP + 20,
            ),
        );
        let tiles = [
            (
                "Windows",
                TileKind::Windows,
                state.acc_windows.load(Ordering::Relaxed),
            ),
            (
                "Dock",
                TileKind::Dock,
                state.acc_dock.load(Ordering::Relaxed),
            ),
            (
                "Ground",
                TileKind::Ground,
                state.acc_ground.load(Ordering::Relaxed),
            ),
        ];
        for (i, (title, kind, on)) in tiles.into_iter().enumerate() {
            let left = tile_left(i);
            let (l, t) = (left as f32, TILES_TOP as f32);
            let (r, b) = (l + TILE_WIDTH as f32, t + TILE_HEIGHT as f32);
            let tile = c.round_rect(l + 0.5, t + 0.5, r - 0.5, b - 0.5, 4.0);
            c.fill(tile.clone(), TILE);
            c.stroke(tile, if on { ACCENT } else { MUTED }, 1.0);
            if let Some(icon) = icon_pixmap(kind, on, scale, time) {
                c.pixmap.draw_pixmap(
                    ((left + 25) as f32 * scale).round() as i32,
                    ((TILES_TOP + 6) as f32 * scale).round() as i32,
                    icon.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
            }
            c.text(
                regular,
                title,
                15.0,
                if on { WHITE } else { MUTED },
                Align::Center,
                (
                    left + 5,
                    TILES_TOP + 36,
                    left + TILE_WIDTH - 5,
                    TILES_TOP + TILE_HEIGHT - 4,
                ),
            );
        }

        // Switches.
        let switches = [
            ("Height limit", state.height_limit.load(Ordering::Relaxed)),
            (
                "Mouse pushes snow",
                state.mouse_flakes.load(Ordering::Relaxed),
            ),
            ("Autostart", (actions.autostart)()),
        ];
        for ((title, on), top) in switches.into_iter().zip(SWITCH_TOPS) {
            c.text(
                regular,
                title,
                15.0,
                TEXT,
                Align::Left,
                (MARGIN_X, top, MARGIN_X + 220, top + SWITCH_ROW_HEIGHT),
            );
            let right = (MARGIN_X + TRACK_WIDTH) as f32;
            let left = right - SWITCH_WIDTH as f32;
            let t = (top + (SWITCH_ROW_HEIGHT - SWITCH_HEIGHT) / 2) as f32;
            let pill = c.round_rect(
                left,
                t,
                right,
                t + SWITCH_HEIGHT as f32,
                SWITCH_HEIGHT as f32 / 2.0,
            );
            c.fill(pill, if on { ACCENT } else { TRACK });
            let knob = (SWITCH_HEIGHT - 4) as f32 / 2.0;
            let cx = if on {
                right - 2.0 - knob
            } else {
                left + 2.0 + knob
            };
            c.circle(cx, t + 2.0 + knob, knob, WHITE);
        }

        // Frame rate.
        c.text(
            regular,
            "Frame rate",
            15.0,
            TEXT,
            Align::Left,
            (20, FPS_TOP, 118, FPS_TOP + 40),
        );
        let current = state.target_fps.load(Ordering::Relaxed);
        for fps in FPS_CHOICES {
            let (l, t, r, b) = fps_button(fps);
            c.rect(
                l,
                t,
                r,
                b,
                if current == fps {
                    ACTIVE_BUTTON
                } else {
                    BUTTON
                },
            );
            let label = if fps == FPS_AUTO {
                "Auto".to_string()
            } else {
                fps.to_string()
            };
            c.text(regular, &label, 15.0, WHITE, Align::Center, (l, t, r, b));
        }

        // Pause / Stop / Clear.
        let paused = state.paused.load(Ordering::Relaxed);
        let stopped = state.snowfall_stopped.load(Ordering::Relaxed);
        for (label, (l, t, r, b)) in [
            (if paused { "Resume" } else { "Pause" }, PAUSE_BUTTON),
            (if stopped { "Start" } else { "Stop" }, STOP_BUTTON),
            ("Clear", CLEAR_BUTTON),
        ] {
            c.rect(l, t, r, b, BUTTON);
            c.text(regular, label, 15.0, WHITE, Align::Center, (l, t, r, b));
        }

        // Version and updates.
        let version = format!("Snowfall v{}", env!("CARGO_PKG_VERSION"));
        c.text(
            regular,
            &version,
            15.0,
            MUTED,
            Align::Left,
            (MARGIN_X, UPDATE_TOP, 170, UPDATE_TOP + 17),
        );
        let update_state = state.update_state.load(Ordering::Relaxed);
        let status = match update_state {
            update::STATE_CHECKING => "Checking...".to_string(),
            update::STATE_UP_TO_DATE => "You have the latest version".to_string(),
            update::STATE_AVAILABLE => format!("Update available: {}", update_tag(state)),
            update::STATE_FAILED => "Check failed".to_string(),
            update::STATE_DOWNLOADING => "Downloading update...".to_string(),
            update::STATE_UPDATE_FAILED => "Update failed".to_string(),
            update::STATE_INSTALLER_OPENED => "Finish in the installer".to_string(),
            _ => String::new(),
        };
        c.text(
            regular,
            &status,
            12.0,
            MUTED,
            Align::Left,
            (MARGIN_X, UPDATE_TOP + 18, 170, UPDATE_TOP + 34),
        );
        let (l, t, r, b) = UPDATE_BUTTON;
        c.rect(l, t, r, b, BUTTON);
        let label = match update_state {
            update::STATE_AVAILABLE => "Update now",
            update::STATE_DOWNLOADING => "Downloading...",
            update::STATE_UPDATE_FAILED => "Open download page",
            _ => "Check for updates",
        };
        c.text(regular, label, 15.0, WHITE, Align::Center, (l, t, r, b));

        Some(pixmap)
    }

    /// The left button went down at (`x`, `y`) in the 100% layout. Returns whether anything changed.
    pub fn press(&mut self, state: &Arc<AppState>, actions: &Actions, x: i32, y: i32) -> bool {
        if (MARGIN_X - GRAB..=MARGIN_X + TRACK_WIDTH + GRAB).contains(&x) {
            let slider = SLIDER_TOPS
                .iter()
                .position(|&top| (top..top + ROW_HEIGHT).contains(&y))
                .map(|i| [Slider::Intensity, Slider::Opacity, Slider::Strength][i]);
            if let Some(slider) = slider {
                // Grabbed by the thumb, the value moves with the mouse from where it is; pressed elsewhere on the
                // track, it jumps there.
                let thumb = thumb_x(state, slider);
                let on_thumb = (x - thumb).abs() <= GRAB;
                self.dragging = Some((slider, if on_thumb { thumb - x } else { 0 }));
                if !on_thumb {
                    set_slider(state, slider, x);
                }
                return true;
            }
        }
        click(state, actions, x, y)
    }

    /// The mouse moved to `x` (100% layout) with the button down. Returns whether anything changed.
    pub fn drag(&mut self, state: &AppState, x: i32) -> bool {
        match self.dragging {
            Some((slider, offset)) => {
                set_slider(state, slider, x + offset);
                true
            }
            None => false,
        }
    }

    /// The button went up, or the window lost the mouse.
    pub fn release(&mut self) {
        self.dragging = None;
    }
}

fn update_tag(state: &AppState) -> String {
    state
        .update_tag
        .lock()
        .map(|tag| tag.clone())
        .unwrap_or_default()
}

fn tile_left(i: usize) -> i32 {
    MARGIN_X + i as i32 * (TILE_WIDTH + TILE_GAP)
}

fn fps_button(fps: usize) -> (i32, i32, i32, i32) {
    let index = FPS_CHOICES.iter().position(|&f| f == fps).unwrap_or(1) as i32;
    let x = 120 + index * 52;
    (x, FPS_TOP, x + 48, FPS_TOP + 40)
}

const PAUSE_BUTTON: (i32, i32, i32, i32) = (20, BUTTON_TOP, 113, BUTTON_TOP + 40);
const STOP_BUTTON: (i32, i32, i32, i32) = (123, BUTTON_TOP, 217, BUTTON_TOP + 40);
const CLEAR_BUTTON: (i32, i32, i32, i32) = (227, BUTTON_TOP, 320, BUTTON_TOP + 40);
const UPDATE_BUTTON: (i32, i32, i32, i32) = (180, UPDATE_TOP, 320, UPDATE_TOP + 34);

fn inside((l, t, r, b): (i32, i32, i32, i32), x: i32, y: i32) -> bool {
    x >= l && x <= r && y >= t && y <= b
}

/// Where the thumb of `slider` is drawn, in the 100% layout.
fn thumb_x(state: &AppState, slider: Slider) -> i32 {
    let (min, max, value) = match slider {
        Slider::Intensity => (50.0, 3000.0, state.target_flakes.load(Ordering::Relaxed)),
        Slider::Opacity => (10.0, 100.0, state.opacity.load(Ordering::Relaxed)),
        Slider::Strength => (25.0, 200.0, state.strength.load(Ordering::Relaxed)),
    };
    let ratio = ((value as f32 - min) / (max - min)).clamp(0.0, 1.0);
    (MARGIN_X as f32 + ratio * TRACK_WIDTH as f32).round() as i32
}

fn set_slider(state: &AppState, slider: Slider, x: i32) {
    let ratio = ((x - MARGIN_X) as f32 / TRACK_WIDTH as f32).clamp(0.0, 1.0);
    match slider {
        Slider::Intensity => {
            let value = 50 + ((ratio * 2950.0 / 50.0).round() * 50.0) as usize;
            state
                .target_flakes
                .store(value.clamp(50, 3000), Ordering::Relaxed);
        }
        Slider::Opacity => {
            let value = 10 + (ratio * 90.0).round() as usize;
            state.opacity.store(value.clamp(10, 100), Ordering::Relaxed);
        }
        Slider::Strength => {
            let value = 25 + (ratio * 175.0).round() as usize;
            state
                .strength
                .store(value.clamp(25, 200), Ordering::Relaxed);
        }
    }
}

/// Turns `flag` over in one step, so a click here and one in the tray at the same moment cannot both read the old
/// value and leave it unchanged.
fn flip(flag: &AtomicBool) {
    flag.fetch_xor(true, Ordering::Relaxed);
}

/// A click outside the sliders. Returns whether anything changed.
fn click(state: &Arc<AppState>, actions: &Actions, x: i32, y: i32) -> bool {
    if (TILES_TOP..=TILES_TOP + TILE_HEIGHT).contains(&y) {
        let flags = [&state.acc_windows, &state.acc_dock, &state.acc_ground];
        for (i, flag) in flags.into_iter().enumerate() {
            if (tile_left(i)..=tile_left(i) + TILE_WIDTH).contains(&x) {
                flip(flag);
                return true;
            }
        }
    }
    if (MARGIN_X..=MARGIN_X + TRACK_WIDTH).contains(&x) {
        let row = SWITCH_TOPS
            .iter()
            .position(|&top| (top..=top + SWITCH_ROW_HEIGHT).contains(&y));
        match row {
            Some(0) => flip(&state.height_limit),
            Some(1) => flip(&state.mouse_flakes),
            Some(_) => {
                (actions.set_autostart)(!(actions.autostart)());
            }
            None => {}
        }
        if row.is_some() {
            return true;
        }
    }
    for fps in FPS_CHOICES {
        if inside(fps_button(fps), x, y) {
            state.target_fps.store(fps, Ordering::Relaxed);
            return true;
        }
    }
    if inside(PAUSE_BUTTON, x, y) {
        flip(&state.paused);
        return true;
    }
    if inside(STOP_BUTTON, x, y) {
        flip(&state.snowfall_stopped);
        return true;
    }
    if inside(CLEAR_BUTTON, x, y) {
        state.clear_requested.store(true, Ordering::Relaxed);
        return true;
    }
    if inside(UPDATE_BUTTON, x, y) {
        match state.update_state.load(Ordering::Relaxed) {
            update::STATE_DOWNLOADING | update::STATE_CHECKING => {}
            update::STATE_AVAILABLE => (actions.start_update)(state, update_tag(state)),
            update::STATE_UPDATE_FAILED => {
                // Once the page is open, the button offers a new check, and with it another try. If no browser
                // could be started, it keeps offering the page.
                if (actions.open_url)(RELEASES_URL) {
                    state
                        .update_state
                        .store(update::STATE_IDLE, Ordering::Release);
                }
            }
            _ => update::start_check(state, || {}),
        }
        return true;
    }
    false
}

/// `pixmap`'s premultiplied RGBA as BGRA bytes, the order the X server and Core Graphics take on little-endian
/// machines. The window is opaque, so the alpha stays 255.
#[cfg_attr(not(unix), allow(dead_code))]
pub fn to_bgra(pixmap: Pixmap) -> Vec<u8> {
    let mut pixels = pixmap.take();
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    static AUTOSTART: AtomicBool = AtomicBool::new(false);
    static UPDATES: AtomicUsize = AtomicUsize::new(0);

    fn actions() -> Actions {
        Actions {
            autostart: || AUTOSTART.load(Ordering::Relaxed),
            set_autostart: |on| {
                AUTOSTART.store(on, Ordering::Relaxed);
                true
            },
            start_update: |_, _| {
                UPDATES.fetch_add(1, Ordering::Relaxed);
            },
            open_url: |_| true,
        }
    }

    #[test]
    fn it_draws_the_whole_window_at_any_scale() {
        let view = SettingsView::new(Fonts::load());
        let state = AppState::new();
        for scale in [1.0, 1.25, 2.0] {
            let pixmap = view.render(&state, &actions(), scale, 0.0).unwrap();
            assert_eq!(
                (pixmap.width(), pixmap.height()),
                (
                    (340.0 * scale).round() as u32,
                    (615.0 * scale).round() as u32
                )
            );
            // Opaque everywhere, and the controls are drawn: not just the background colour.
            let pixels = pixmap.data().as_chunks::<4>().0;
            assert!(pixels.iter().all(|px| px[3] == 255));
            assert!(pixels
                .iter()
                .any(|px| px[..3] == [ACCENT.0, ACCENT.1, ACCENT.2]));
        }
    }

    #[test]
    fn the_labels_are_drawn() {
        let fonts = Fonts::load();
        assert!(fonts.regular.is_some(), "no UI font on this machine");
        let state = AppState::new();
        let with = SettingsView::new(fonts)
            .render(&state, &actions(), 1.0, 0.0)
            .unwrap();
        let without = SettingsView::new(Fonts {
            regular: None,
            bold: None,
        })
        .render(&state, &actions(), 1.0, 0.0)
        .unwrap();
        // The "Frame rate" label's box: background only without a font, light text with one.
        let lit = |pixmap: &Pixmap| {
            (FPS_TOP..FPS_TOP + 40)
                .flat_map(|y| (20..118).map(move |x| (x, y)))
                .filter(|&(x, y)| pixmap.pixel(x as u32, y as u32).unwrap().red() > 150)
                .count()
        };
        assert_eq!(lit(&without), 0);
        assert!(lit(&with) > 30);
    }

    #[test]
    fn a_slider_is_taken_by_the_edge_of_its_thumb_without_a_jump() {
        let state = Arc::new(AppState::new());
        let actions = actions();
        let mut view = SettingsView::new(Fonts {
            regular: None,
            bold: None,
        });
        // Opacity at 100%: the thumb's right half sticks out past the track's end.
        state.opacity.store(100, Ordering::Relaxed);
        let y = SLIDER_TOPS[1] + 32;
        assert!(view.press(&state, &actions, MARGIN_X + TRACK_WIDTH + 7, y));
        assert_eq!(state.opacity.load(Ordering::Relaxed), 100);
        // Moved 30 px left, it follows the mouse from where it was (30 px = 9%).
        assert!(view.drag(&state, MARGIN_X + TRACK_WIDTH + 7 - 30));
        assert_eq!(state.opacity.load(Ordering::Relaxed), 91);
        view.release();
        // Pressed on the track away from the thumb, it jumps there.
        assert!(view.press(&state, &actions, MARGIN_X, y));
        assert_eq!(state.opacity.load(Ordering::Relaxed), 10);
    }

    #[test]
    fn clicks_change_the_settings_like_on_windows() {
        let state = Arc::new(AppState::new());
        let actions = actions();
        let mut view = SettingsView::new(Fonts {
            regular: None,
            bold: None,
        });
        // Dragging the Intensity slider to its right end.
        assert!(view.press(&state, &actions, MARGIN_X, SLIDER_TOPS[0] + 30));
        assert!(view.drag(&state, MARGIN_X + TRACK_WIDTH));
        assert_eq!(state.target_flakes.load(Ordering::Relaxed), 3000);
        view.release();
        assert!(!view.drag(&state, MARGIN_X));
        // The Ground tile, the Autostart switch, the 60 fps button, Pause.
        assert!(view.press(&state, &actions, tile_left(2) + 10, TILES_TOP + 10));
        assert!(state.acc_ground.load(Ordering::Relaxed));
        let before = AUTOSTART.load(Ordering::Relaxed);
        assert!(view.press(&state, &actions, MARGIN_X + 10, SWITCH_TOPS[2] + 10));
        assert_ne!(AUTOSTART.load(Ordering::Relaxed), before);
        let (l, t, ..) = fps_button(60);
        assert!(view.press(&state, &actions, l + 5, t + 5));
        assert_eq!(state.target_fps.load(Ordering::Relaxed), 60);
        assert!(view.press(&state, &actions, PAUSE_BUTTON.0 + 5, PAUSE_BUTTON.1 + 5));
        assert!(state.paused.load(Ordering::Relaxed));
        // An update that is available is installed from the button.
        state
            .update_state
            .store(update::STATE_AVAILABLE, Ordering::Relaxed);
        let updates = UPDATES.load(Ordering::Relaxed);
        assert!(view.press(&state, &actions, UPDATE_BUTTON.0 + 5, UPDATE_BUTTON.1 + 5));
        assert_eq!(UPDATES.load(Ordering::Relaxed), updates + 1);
        // Empty space does nothing.
        assert!(!view.press(&state, &actions, 5, 5));
    }
}
