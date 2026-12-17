//! The look of the settings window, shared by every platform: a frosted, wintry glass. Windows draws these shapes
//! and its text with GDI on top (`sys/windows/settings_ui.rs`); Linux and macOS draw them and their text with
//! tiny-skia and `ab_glyph` (`settings_view.rs`). The layout is in pixels at 100% scaling.

use crate::app::{AppState, FPS_CHOICES};
use std::sync::atomic::Ordering;
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, PixmapPaint,
    Point, Rect, Shader, SpreadMode, Stroke, Transform,
};

// ---- Layout (100% pixels) ----

pub const CLIENT_WIDTH: i32 = 340;
pub const CLIENT_HEIGHT: i32 = 570;
pub const MARGIN_X: i32 = 20;
pub const TRACK_WIDTH: i32 = 300;
pub const SLIDER_TOPS: [i32; 3] = [12, 66, 120];
/// The slider track's centre line, below a row's top.
pub const TRACK_CENTER: f32 = 35.0;
pub const THUMB_SIZE: i32 = 16;
/// How far from the track's ends, and from the thumb's centre, a press still takes the slider: the thumb sticks out
/// half its size past the track at either end, and its ring two pixels more. One pixel more than that, for rounding
/// at odd scalings.
pub const GRAB: i32 = THUMB_SIZE / 2 + 3;
pub const ACC_HEADER_TOP: i32 = 185;
pub const TILES_TOP: i32 = 210;
pub const TILE_WIDTH: i32 = 90;
pub const TILE_HEIGHT: i32 = 66;
pub const TILE_GAP: i32 = 15;
pub const SWITCH_TOPS: [i32; 3] = [290, 335, 380];
pub const SWITCH_ROW_HEIGHT: i32 = 35;
pub const SWITCH_WIDTH: i32 = 42;
pub const SWITCH_HEIGHT: i32 = 22;
pub const FPS_TOP: i32 = 430;
pub const FPS_LEFT: i32 = 120;
pub const FPS_SEGMENT: i32 = 50;
pub const BUTTON_TOP: i32 = 478;
pub const UPDATE_TOP: i32 = 524;
/// Height of the frame rate control and the Pause, Stop and Clear buttons.
pub const CONTROL_HEIGHT: i32 = 34;

/// Height of the title bar Windows' window draws itself, above the layout.
#[cfg_attr(unix, allow(dead_code))]
pub const TITLE_HEIGHT: i32 = 32;
/// The close button in the title bar, in the title bar's own coordinates (its top at 0).
#[cfg_attr(unix, allow(dead_code))]
pub const CLOSE_BOX: Box4 = (CLIENT_WIDTH - 46, 0, CLIENT_WIDTH, TITLE_HEIGHT);

/// A box: left, top, right, bottom.
pub type Box4 = (i32, i32, i32, i32);

pub const PAUSE_BUTTON: Box4 = (20, BUTTON_TOP, 113, BUTTON_TOP + CONTROL_HEIGHT);
pub const STOP_BUTTON: Box4 = (123, BUTTON_TOP, 217, BUTTON_TOP + CONTROL_HEIGHT);
pub const CLEAR_BUTTON: Box4 = (227, BUTTON_TOP, 320, BUTTON_TOP + CONTROL_HEIGHT);
pub const UPDATE_BUTTON: Box4 = (188, UPDATE_TOP, 320, UPDATE_TOP + 30);

pub fn tile_left(i: usize) -> i32 {
    MARGIN_X + i as i32 * (TILE_WIDTH + TILE_GAP)
}

/// The `i`th segment of the frame rate control (20, 30, 60, Auto).
pub fn fps_segment(i: usize) -> Box4 {
    let l = FPS_LEFT + i as i32 * FPS_SEGMENT;
    (l, FPS_TOP, l + FPS_SEGMENT, FPS_TOP + CONTROL_HEIGHT)
}

/// The switch of row `top`.
/// The switch whose pill is at (`x`, `y`), with a couple of pixels around it. Its label is only text, as in
/// Windows 11 and macOS.
pub fn switch_at(x: i32, y: i32) -> Option<usize> {
    SWITCH_TOPS.iter().position(|&top| {
        let (l, t, r, b) = switch_box(top);
        inside((l - 2, t - 2, r + 2, b + 2), x, y)
    })
}

fn switch_box(top: i32) -> Box4 {
    let r = MARGIN_X + TRACK_WIDTH;
    let t = top + (SWITCH_ROW_HEIGHT - SWITCH_HEIGHT) / 2;
    (r - SWITCH_WIDTH, t, r, t + SWITCH_HEIGHT)
}

pub fn inside((l, t, r, b): Box4, x: i32, y: i32) -> bool {
    x >= l && x <= r && y >= t && y <= b
}

// ---- Colours ----

pub type Rgb = (u8, u8, u8);

/// Labels.
pub const TEXT: Rgb = (0xE6, 0xF0, 0xFA);
/// Values next to the sliders.
pub const VALUE_TEXT: Rgb = (0xA8, 0xDC, 0xFF);
/// The section heading.
pub const HEADING_TEXT: Rgb = (0xE6, 0xF0, 0xFA);
/// Version, update status, and the label of a tile that is off.
pub const MUTED_TEXT: Rgb = (0x7A, 0x8F, 0xA8);
/// Text on a button.
pub const BUTTON_TEXT: Rgb = (0xF2, 0xF8, 0xFF);
/// Text on a control filled with ice.
pub const ON_ICE_TEXT: Rgb = (0x0B, 0x1A, 0x2E);
/// The section heading, in Windows 11's sentence case.
pub const HEADING: &str = "Accumulate";

const SKY_TOP: Rgb = (0x15, 0x20, 0x33);
const SKY_BOTTOM: Rgb = (0x0B, 0x10, 0x1C);
const ICE: Rgb = (0x6C, 0xBE, 0xFF);
const ICE_LIGHT: Rgb = (0xB4, 0xE6, 0xFF);
const FROST: Rgb = (0xFF, 0xFF, 0xFF);
/// The knob of a frozen switch: the deep blue of thick ice.
const DEEP_ICE: Rgb = (0x2A, 0x78, 0xC8);

/// The background's top colour, for the title bar to match it (Windows 11).
#[cfg_attr(unix, allow(dead_code))]
pub const TITLE_BAR: Rgb = SKY_TOP;

// ---- What the mouse is over ----

/// The control under the mouse.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Hot {
    #[default]
    None,
    Slider(usize),
    Tile(usize),
    Switch(usize),
    Fps(usize),
    /// Pause, Stop, Clear, the update button.
    Button(usize),
}

/// The slider whose track or thumb is at (`x`, `y`): within `GRAB` of the track's ends and of its centre line, as
/// far as the thumb reaches, not over the label above it.
pub fn slider_at(x: i32, y: i32) -> Option<usize> {
    if !(MARGIN_X - GRAB..=MARGIN_X + TRACK_WIDTH + GRAB).contains(&x) {
        return None;
    }
    SLIDER_TOPS.iter().position(|&top| {
        let center = top + TRACK_CENTER as i32;
        (center - GRAB..=center + GRAB).contains(&y)
    })
}

/// The control at (`x`, `y`) in the 100% layout.
pub fn hot_at(x: i32, y: i32) -> Hot {
    if let Some(i) = slider_at(x, y) {
        return Hot::Slider(i);
    }
    for i in 0..3 {
        if inside(
            (
                tile_left(i),
                TILES_TOP,
                tile_left(i) + TILE_WIDTH,
                TILES_TOP + TILE_HEIGHT,
            ),
            x,
            y,
        ) {
            return Hot::Tile(i);
        }
    }
    if let Some(i) = switch_at(x, y) {
        return Hot::Switch(i);
    }
    for i in 0..4 {
        if inside(fps_segment(i), x, y) {
            return Hot::Fps(i);
        }
    }
    for (i, b) in [PAUSE_BUTTON, STOP_BUTTON, CLEAR_BUTTON, UPDATE_BUTTON]
        .into_iter()
        .enumerate()
    {
        if inside(b, x, y) {
            return Hot::Button(i);
        }
    }
    Hot::None
}

// ---- What to draw ----

/// The state of the controls, as drawn.
#[derive(Clone, Copy, Default)]
pub struct Look {
    /// Where each slider's thumb is, 0 to 1.
    pub sliders: [f32; 3],
    pub tiles: [bool; 3],
    pub switches: [bool; 3],
    /// The selected frame rate segment.
    pub fps: usize,
    /// Pause and Stop show that they are holding the snow; the update button that an update is there.
    pub buttons_active: [bool; 4],
    pub hot: Hot,
    /// The left button is down on `hot`.
    pub pressed: bool,
}

/// Where slider `i` (Intensity, Opacity, Strength) stands, 0 to 1.
pub fn slider_ratio(state: &AppState, i: usize) -> f32 {
    let (min, max, value) = match i {
        0 => (50.0, 3000.0, state.target_flakes.load(Ordering::Relaxed)),
        1 => (10.0, 100.0, state.opacity.load(Ordering::Relaxed)),
        _ => (25.0, 200.0, state.strength.load(Ordering::Relaxed)),
    };
    ((value as f32 - min) / (max - min)).clamp(0.0, 1.0)
}

/// The look of the controls for `state`.
pub fn look(state: &AppState, autostart: bool, hot: Hot, pressed: bool) -> Look {
    let fps = state.target_fps.load(Ordering::Relaxed);
    Look {
        sliders: [0, 1, 2].map(|i| slider_ratio(state, i)),
        tiles: [&state.acc_windows, &state.acc_dock, &state.acc_ground]
            .map(|flag| flag.load(Ordering::Relaxed)),
        switches: [
            state.height_limit.load(Ordering::Relaxed),
            state.mouse_flakes.load(Ordering::Relaxed),
            autostart,
        ],
        fps: FPS_CHOICES.iter().position(|&f| f == fps).unwrap_or(1),
        buttons_active: [
            state.paused.load(Ordering::Relaxed),
            state.snowfall_stopped.load(Ordering::Relaxed),
            false,
            state.update_state.load(Ordering::Relaxed) == crate::update::STATE_AVAILABLE,
        ],
        hot,
        pressed,
    }
}

/// Draws the window's background and controls, in the 100% layout mapped onto the pixmap by `transform`. Text is
/// left to the caller. With `tiles_only`, only what lies under the tiles is drawn (the tiles' animation).
pub fn paint(pixmap: &mut Pixmap, transform: Transform, look: &Look, tiles_only: bool) {
    let mut p = Painter { pixmap, transform };
    p.background();
    if !tiles_only {
        for (i, &top) in SLIDER_TOPS.iter().enumerate() {
            let hot = look.hot == Hot::Slider(i);
            p.slider(top, look.sliders[i], hot, hot && look.pressed);
        }
        for (i, &top) in SWITCH_TOPS.iter().enumerate() {
            let hot = look.hot == Hot::Switch(i);
            p.switch(top, look.switches[i], hot, hot && look.pressed);
        }
        p.fps(look);
        for (i, b) in [PAUSE_BUTTON, STOP_BUTTON, CLEAR_BUTTON, UPDATE_BUTTON]
            .into_iter()
            .enumerate()
        {
            let hot = look.hot == Hot::Button(i);
            p.button(b, hot, hot && look.pressed, look.buttons_active[i]);
        }
        p.separator(ACC_HEADER_TOP - 6);
        p.separator(SWITCH_TOPS[0] - 6);
        p.separator(FPS_TOP - 7);
    }
    for i in 0..3 {
        let hot = look.hot == Hot::Tile(i);
        p.tile(
            (
                tile_left(i),
                TILES_TOP,
                tile_left(i) + TILE_WIDTH,
                TILES_TOP + TILE_HEIGHT,
            ),
            hot,
            hot && look.pressed,
            look.tiles[i],
        );
    }
}

/// Draws a title bar `size` (width, height) in the layout's units mapped by `transform`: the sky's top, a little
/// lighter, faintly cracked like a sheet of ice. With `close` (under the mouse, pressed), the close button Windows'
/// window draws itself on the right, red under the mouse; macOS keeps its own buttons. The title is left to the
/// caller.
#[cfg_attr(all(unix, not(target_os = "macos")), allow(dead_code))]
pub fn paint_title(
    pixmap: &mut Pixmap,
    transform: Transform,
    (w, h): (f32, f32),
    close: Option<(bool, bool)>,
) {
    let mut p = Painter { pixmap, transform };
    let band = Rect::from_ltrb(-1.0, -1.0, w + 1.0, h).map(PathBuilder::from_rect);
    p.fill(
        band,
        &gradient(
            (0.0, 0.0),
            (0.0, h),
            &[(0.0, (0x1C, 0x2A, 0x42), 1.0), (1.0, SKY_TOP, 1.0)],
        ),
    );
    p.cracks((0.0, 0.0, w * 0.5, h), 0.0, 0.45);
    p.cracks((w * 0.42, 0.0, w - 46.0, h), 0.0, 0.35);
    p.fill(
        Rect::from_ltrb(0.0, h - 1.0, w, h).map(PathBuilder::from_rect),
        &solid(FROST, 0.07),
    );
    let Some((hot, pressed)) = close else {
        return;
    };
    let (l, t, r, b) = (w - 46.0, 0.0, w, h);
    if hot {
        let red = if pressed {
            (0xA3, 0x26, 0x1A)
        } else {
            (0xC4, 0x2B, 0x1C)
        };
        p.fill(
            Rect::from_ltrb(l, t, r, b).map(PathBuilder::from_rect),
            &solid(red, 1.0),
        );
    }
    let (cx, cy, arm) = ((l + r) / 2.0, (t + b) / 2.0, 5.0);
    let mut pb = PathBuilder::new();
    pb.move_to(cx - arm, cy - arm);
    pb.line_to(cx + arm, cy + arm);
    pb.move_to(cx + arm, cy - arm);
    pb.line_to(cx - arm, cy + arm);
    p.stroke(pb.finish(), &solid(FROST, if hot { 1.0 } else { 0.8 }), 1.0);
}

/// Draws a tile's icon (from `tile_icons`, at the pixmap's scale) onto its tile.
pub fn tile_icon(pixmap: &mut Pixmap, transform: Transform, i: usize, icon: &Pixmap) {
    let x = (tile_left(i) + 25) as f32 * transform.sx + transform.tx;
    let y = (TILES_TOP + 6) as f32 * transform.sy + transform.ty;
    pixmap.draw_pixmap(
        x.round() as i32,
        y.round() as i32,
        icon.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}

/// The label box of tile `i`.
pub fn tile_label(i: usize) -> Box4 {
    let l = tile_left(i);
    (
        l + 5,
        TILES_TOP + 36,
        l + TILE_WIDTH - 5,
        TILES_TOP + TILE_HEIGHT - 4,
    )
}

struct Painter<'a> {
    pixmap: &'a mut Pixmap,
    transform: Transform,
}

fn color(rgb: Rgb, alpha: f32) -> Color {
    Color::from_rgba8(
        rgb.0,
        rgb.1,
        rgb.2,
        (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

fn solid(rgb: Rgb, alpha: f32) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(color(rgb, alpha));
    paint.anti_alias = true;
    paint
}

fn gradient(from: (f32, f32), to: (f32, f32), stops: &[(f32, Rgb, f32)]) -> Paint<'static> {
    let stops = stops
        .iter()
        .map(|&(at, rgb, alpha)| GradientStop::new(at, color(rgb, alpha)))
        .collect();
    let shader = LinearGradient::new(
        Point::from_xy(from.0, from.1),
        Point::from_xy(to.0, to.1),
        stops,
        SpreadMode::Pad,
        Transform::identity(),
    )
    .unwrap_or(Shader::SolidColor(Color::TRANSPARENT));
    Paint {
        shader,
        anti_alias: true,
        ..Paint::default()
    }
}

fn round_rect(l: f32, t: f32, r: f32, b: f32, radius: f32) -> Option<Path> {
    let radius = radius.min((r - l) / 2.0).min((b - t) / 2.0);
    // A circle's quarter as a cubic: control points at 0.5523 of the radius.
    let k = radius * 0.447_715;
    let mut pb = PathBuilder::new();
    pb.move_to(l + radius, t);
    pb.line_to(r - radius, t);
    pb.cubic_to(r - k, t, r, t + k, r, t + radius);
    pb.line_to(r, b - radius);
    pb.cubic_to(r, b - k, r - k, b, r - radius, b);
    pb.line_to(l + radius, b);
    pb.cubic_to(l + k, b, l, b - k, l, b - radius);
    pb.line_to(l, t + radius);
    pb.cubic_to(l, t + k, l + k, t, l + radius, t);
    pb.close();
    pb.finish()
}

impl Painter<'_> {
    fn fill(&mut self, path: Option<Path>, paint: &Paint) {
        if let Some(path) = path {
            self.pixmap
                .fill_path(&path, paint, FillRule::Winding, self.transform, None);
        }
    }

    fn stroke(&mut self, path: Option<Path>, paint: &Paint, width: f32) {
        if let Some(path) = path {
            let stroke = Stroke {
                width,
                ..Stroke::default()
            };
            self.pixmap
                .stroke_path(&path, paint, &stroke, self.transform, None);
        }
    }

    fn circle(&mut self, cx: f32, cy: f32, radius: f32, paint: &Paint) {
        self.fill(PathBuilder::from_circle(cx, cy, radius), paint);
    }

    /// A night sky: deep blue darkening downwards, a faint cold glow at the top and a few still snowflakes.
    fn background(&mut self) {
        let (w, h) = (CLIENT_WIDTH as f32, CLIENT_HEIGHT as f32);
        let whole = Rect::from_ltrb(-1.0, -1.0, w + 1.0, h + 1.0).map(PathBuilder::from_rect);
        self.fill(
            whole.clone(),
            &gradient(
                (0.0, 0.0),
                (0.0, h),
                &[(0.0, SKY_TOP, 1.0), (1.0, SKY_BOTTOM, 1.0)],
            ),
        );
        self.fill(
            whole,
            &gradient(
                (w * 0.3, 0.0),
                (w * 0.55, h * 0.45),
                &[(0.0, ICE, 0.10), (1.0, ICE, 0.0)],
            ),
        );
        // Flakes at fixed places (a small generator with a fixed seed), so the window looks the same every time.
        let mut seed: u32 = 0x5EED_F1A4;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        for _ in 0..46 {
            let (x, y) = (next() * w, next() * h);
            let size = 0.5 + next() * 1.1;
            let alpha = 0.05 + next() * 0.12;
            self.circle(x, y, size, &solid(FROST, alpha));
        }
    }

    /// A hairline between sections, fading out at both ends.
    fn separator(&mut self, y: i32) {
        let (l, r) = (MARGIN_X as f32, (MARGIN_X + TRACK_WIDTH) as f32);
        let y = y as f32;
        self.fill(
            Rect::from_ltrb(l, y, r, y + 1.0).map(PathBuilder::from_rect),
            &gradient(
                (l, 0.0),
                (r, 0.0),
                &[(0.0, FROST, 0.0), (0.5, FROST, 0.10), (1.0, FROST, 0.0)],
            ),
        );
    }

    /// A Windows 11 control's face: a faint fill and a hairline edge a little brighter along the top, lifting
    /// under the mouse and sinking when pressed. `accent` fills it with ice instead.
    fn control(&mut self, (l, t, r, b): Box4, radius: f32, hot: bool, pressed: bool, accent: bool) {
        let (l, t, r, b) = (
            l as f32 + 0.5,
            t as f32 + 0.5,
            r as f32 - 0.5,
            b as f32 - 0.5,
        );
        let shape = || round_rect(l, t, r, b, radius);
        if accent {
            let fill = if pressed {
                solid(ICE, 0.80)
            } else if hot {
                gradient(
                    (0.0, t),
                    (0.0, b),
                    &[(0.0, ICE_LIGHT, 1.0), (1.0, ICE, 1.0)],
                )
            } else {
                solid(ICE, 1.0)
            };
            self.fill(shape(), &fill);
            self.cracks((l, t, r, b), radius, 1.0);
            self.stroke(
                shape(),
                &gradient(
                    (0.0, t),
                    (0.0, b),
                    &[
                        (0.0, FROST, 0.16),
                        (0.9, FROST, 0.0),
                        (1.0, (0, 0, 0), 0.25),
                    ],
                ),
                1.0,
            );
        } else {
            let alpha = if pressed {
                0.035
            } else if hot {
                0.10
            } else {
                0.065
            };
            self.fill(shape(), &solid(FROST, alpha));
            self.stroke(
                shape(),
                &gradient(
                    (0.0, t),
                    (0.0, b),
                    &[
                        (0.0, FROST, 0.11),
                        (1.0, FROST, if pressed { 0.05 } else { 0.07 }),
                    ],
                ),
                1.0,
            );
        }
    }

    /// Cracks in the ice of a lit control, inside the rounded box (`l`, `t`, `r`, `b`) with corner `radius`: frost
    /// stars, like snowflakes broken into the ice. Each box gets its own from its position, the same every frame.
    fn cracks(&mut self, (l, t, r, b): (f32, f32, f32, f32), radius: f32, strength: f32) {
        let mut seed = (l as u32).wrapping_mul(73_856_093)
            ^ (t as u32).wrapping_mul(19_349_663)
            ^ (r as u32).wrapping_mul(83_492_791)
            ^ 0x9E37_79B9;
        let mut rng = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        let (w, h) = (r - l, b - t);
        let mut cracks: Vec<Vec<(f32, f32)>> = Vec::new();
        // Frost stars: from a point, five to seven arms at uneven angles, each a little crooked, with side branches
        // that shorten towards its tip, as on a snowflake. A wide control gets two.
        let stars = if w > h * 2.5 && rng() > 0.35 { 2 } else { 1 };
        for star in 0..stars {
            let span = w / stars as f32;
            let centre = (
                l + span * (star as f32 + 0.25 + rng() * 0.5),
                t + h * (0.3 + rng() * 0.4),
            );
            let arms = 5 + (rng() * 3.0) as usize;
            let turn = rng() * std::f32::consts::TAU;
            let reach = (span * 0.42).max(h * 0.6) * (0.8 + rng() * 0.4);
            for arm in 0..arms {
                let angle =
                    turn + std::f32::consts::TAU * arm as f32 / arms as f32 + (rng() - 0.5) * 0.5;
                let len = reach * (0.55 + rng() * 0.6);
                // The arm, in three crooked runs.
                let mut line = vec![centre];
                let (mut x, mut y) = centre;
                let mut heading = angle;
                for _ in 0..3 {
                    heading += (rng() - 0.5) * 0.35;
                    x += heading.cos() * len / 3.0;
                    y += heading.sin() * len / 3.0;
                    line.push((x, y));
                }
                // Side branches, shorter towards the tip, now on one side, now on both.
                for (k, &(bx, by)) in line[1..].iter().enumerate() {
                    let size = len * (0.34 - k as f32 * 0.09) * (0.7 + rng() * 0.6);
                    if size < 1.5 || rng() < 0.25 {
                        continue;
                    }
                    for side in [-1.0f32, 1.0] {
                        if rng() < 0.3 {
                            continue;
                        }
                        let a = angle + side * (0.85 + (rng() - 0.5) * 0.4);
                        cracks.push(vec![(bx, by), (bx + a.cos() * size, by + a.sin() * size)]);
                    }
                }
                cracks.push(line);
            }
        }

        // Clipped to the control, so cracks run to its edge but not past its corners.
        let Some(shape) = round_rect(l, t, r, b, radius) else {
            return;
        };
        let Some(mut mask) = tiny_skia::Mask::new(self.pixmap.width(), self.pixmap.height()) else {
            return;
        };
        mask.fill_path(&shape, FillRule::Winding, true, self.transform);
        let mut pb = PathBuilder::new();
        for crack in &cracks {
            pb.move_to(crack[0].0, crack[0].1);
            for p in &crack[1..] {
                pb.line_to(p.0, p.1);
            }
        }
        let Some(path) = pb.finish() else { return };
        let stroke = |width| Stroke {
            width,
            line_cap: tiny_skia::LineCap::Round,
            line_join: tiny_skia::LineJoin::Miter,
            ..Stroke::default()
        };
        // The break's depth, a hair below, then its bright edge.
        let below = self.transform.pre_translate(0.4, 0.6);
        self.pixmap.stroke_path(
            &path,
            &solid(DEEP_ICE, 0.38 * strength),
            &stroke(1.1),
            below,
            Some(&mask),
        );
        self.pixmap.stroke_path(
            &path,
            &solid(FROST, 0.62 * strength),
            &stroke(0.7),
            self.transform,
            Some(&mask),
        );
    }

    fn button(&mut self, b: Box4, hot: bool, pressed: bool, active: bool) {
        self.control(b, 5.0, hot, pressed, active);
    }

    /// A tile: a card, outlined in ice and faintly tinted when it is on.
    fn tile(&mut self, (l, t, r, b): Box4, hot: bool, pressed: bool, on: bool) {
        self.control((l, t, r, b), 8.0, hot, pressed, false);
        if on {
            let (l, t, r, b) = (
                l as f32 + 0.75,
                t as f32 + 0.75,
                r as f32 - 0.75,
                b as f32 - 0.75,
            );
            self.fill(round_rect(l, t, r, b, 7.5), &solid(ICE, 0.12));
            self.stroke(round_rect(l, t, r, b, 7.5), &solid(ICE, 0.95), 1.5);
        }
    }

    /// A Windows 11 slider: a thin rail filled in ice up to a round thumb whose ice centre grows under the mouse
    /// and shrinks while held.
    fn slider(&mut self, top: i32, ratio: f32, hot: bool, pressed: bool) {
        let (l, r) = (MARGIN_X as f32, (MARGIN_X + TRACK_WIDTH) as f32);
        let y = top as f32 + TRACK_CENTER;
        let x = l + ratio.clamp(0.0, 1.0) * (r - l);
        self.fill(round_rect(l, y - 2.0, r, y + 2.0, 2.0), &solid(FROST, 0.24));
        if x > l + 1.0 {
            self.fill(round_rect(l, y - 2.0, x, y + 2.0, 2.0), &solid(ICE, 1.0));
        }
        let outer = THUMB_SIZE as f32 / 2.0 + 2.0;
        self.circle(x, y + 1.0, outer, &solid((0, 0, 0), 0.25));
        self.circle(x, y, outer, &solid((0x2B, 0x3B, 0x52), 1.0));
        self.stroke(
            PathBuilder::from_circle(x, y, outer - 0.5),
            &gradient(
                (0.0, y - outer),
                (0.0, y + outer),
                &[(0.0, FROST, 0.20), (1.0, FROST, 0.06)],
            ),
            1.0,
        );
        let inner = if pressed {
            4.5
        } else if hot {
            7.0
        } else {
            5.5
        };
        self.circle(x, y, inner, &solid(if hot { ICE_LIGHT } else { ICE }, 1.0));
    }

    /// A toggle that freezes when on: a pane of frosted ice with a few frost streaks and a knob of deep ice. Off, it is dark with a plain grey knob. Under the mouse the knob grows a little.
    fn switch(&mut self, top: i32, on: bool, hot: bool, pressed: bool) {
        let (l, t, r, b) = switch_box(top);
        let (l, t, r, b) = (l as f32, t as f32, r as f32, b as f32);
        let h = b - t;
        let pill = || round_rect(l, t, r, b, h / 2.0);
        let knob = h / 2.0 - 2.5
            + if pressed {
                0.5
            } else if hot {
                1.0
            } else {
                0.0
            };
        let cy = t + h / 2.0;
        if on {
            // A cold glow around the ice.
            self.stroke(
                pill(),
                &solid(ICE_LIGHT, if hot { 0.22 } else { 0.14 }),
                5.0,
            );
            self.fill(
                pill(),
                &gradient(
                    (l, t),
                    (r, b),
                    &[
                        (0.0, FROST, 0.92),
                        (0.55, ICE_LIGHT, 0.95),
                        (1.0, ICE, 0.95),
                    ],
                ),
            );
            // Frost streaks across the ice.
            for (x0, len) in [(l + 6.0, 9.0), (l + 13.0, 6.0), (l + 19.0, 4.0)] {
                let mut pb = PathBuilder::new();
                pb.move_to(x0, b - 4.0);
                pb.line_to(x0 + len * 0.7, b - 4.0 - len);
                self.stroke(pb.finish(), &solid(FROST, 0.75), 1.0);
            }
            self.stroke(
                round_rect(l + 0.5, t + 0.5, r - 0.5, b - 0.5, h / 2.0 - 0.5),
                &solid(FROST, 0.9),
                1.0,
            );
            let cx = r - h / 2.0;
            self.circle(cx, cy + 0.8, knob, &solid((0, 0, 0), 0.25));
            self.circle(cx, cy, knob, &solid(DEEP_ICE, 1.0));
        } else {
            self.fill(pill(), &solid((0x08, 0x0D, 0x18), 0.55));
            self.fill(pill(), &solid(FROST, if hot { 0.07 } else { 0.03 }));
            self.stroke(
                round_rect(l + 0.5, t + 0.5, r - 0.5, b - 0.5, h / 2.0 - 0.5),
                &solid(FROST, if hot { 0.45 } else { 0.32 }),
                1.0,
            );
            let cx = l + h / 2.0;
            self.circle(cx, cy, knob, &solid((0x8A, 0x9B, 0xB2), 1.0));
        }
    }

    /// The frame rate: one control split into four, the selected part filled with ice.
    fn fps(&mut self, look: &Look) {
        let (l, t, _, b) = fps_segment(0);
        let (_, _, r, _) = fps_segment(3);
        self.control((l, t, r, b), 6.0, false, false, false);
        if let Hot::Fps(i) = look.hot {
            if i != look.fps {
                let (sl, st, sr, sb) = fps_segment(i);
                let alpha = if look.pressed { 0.03 } else { 0.07 };
                self.fill(
                    round_rect(
                        sl as f32 + 3.0,
                        st as f32 + 3.0,
                        sr as f32 - 3.0,
                        sb as f32 - 3.0,
                        4.0,
                    ),
                    &solid(FROST, alpha),
                );
            }
        }
        // Thin dividers between parts that are not selected.
        for i in 1..4 {
            if i != look.fps && i != look.fps + 1 {
                let x = fps_segment(i).0 as f32;
                self.fill(
                    Rect::from_ltrb(x - 0.5, t as f32 + 11.0, x + 0.5, b as f32 - 11.0)
                        .map(PathBuilder::from_rect),
                    &solid(FROST, 0.10),
                );
            }
        }
        let (sl, st, sr, sb) = fps_segment(look.fps);
        self.control((sl + 3, st + 3, sr - 3, sb - 3), 4.0, false, false, true);
    }
}

/// The text colour on button `i` (Pause, Stop, Clear, update): dark on ice.
pub fn button_text(look: &Look, i: usize) -> Rgb {
    if look.buttons_active[i] {
        ON_ICE_TEXT
    } else {
        BUTTON_TEXT
    }
}

/// The text colour on the frame rate segment `i`.
pub fn fps_text(look: &Look, i: usize) -> Rgb {
    if i == look.fps {
        ON_ICE_TEXT
    } else {
        BUTTON_TEXT
    }
}

/// The label colour of tile `i`.
pub fn tile_text(look: &Look, i: usize) -> Rgb {
    if look.tiles[i] {
        BUTTON_TEXT
    } else {
        MUTED_TEXT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_control_is_found_under_the_mouse() {
        assert_eq!(
            hot_at(MARGIN_X + TRACK_WIDTH + THUMB_SIZE / 2, SLIDER_TOPS[1] + 35),
            Hot::Slider(1)
        );
        assert_eq!(hot_at(tile_left(2) + 10, TILES_TOP + 10), Hot::Tile(2));
        assert_eq!(
            hot_at(MARGIN_X + TRACK_WIDTH - 10, SWITCH_TOPS[2] + 17),
            Hot::Switch(2)
        );
        // A switch's label is only text.
        assert_eq!(hot_at(MARGIN_X + 10, SWITCH_TOPS[2] + 17), Hot::None);
        let (l, t, ..) = fps_segment(3);
        assert_eq!(hot_at(l + 5, t + 5), Hot::Fps(3));
        assert_eq!(
            hot_at(UPDATE_BUTTON.0 + 5, UPDATE_BUTTON.1 + 5),
            Hot::Button(3)
        );
        assert_eq!(hot_at(5, 5), Hot::None);
    }

    #[test]
    fn the_frame_rate_segments_meet_and_end_with_the_track() {
        assert_eq!(fps_segment(0).2, fps_segment(1).0);
        assert_eq!(fps_segment(3).2, MARGIN_X + TRACK_WIDTH);
    }

    #[test]
    fn the_window_paints_opaque_at_any_scale() {
        for scale in [1.0, 1.25, 2.0] {
            let w = (CLIENT_WIDTH as f32 * scale).round() as u32;
            let h = (CLIENT_HEIGHT as f32 * scale).round() as u32;
            let mut pixmap = Pixmap::new(w, h).unwrap();
            let look = Look {
                sliders: [0.0, 0.5, 1.0],
                tiles: [true, false, true],
                switches: [true, false, true],
                fps: 3,
                hot: Hot::Button(0),
                ..Look::default()
            };
            paint(
                &mut pixmap,
                Transform::from_scale(scale, scale),
                &look,
                false,
            );
            assert!(pixmap.pixels().iter().all(|p| p.alpha() == 255));
        }
    }
}
