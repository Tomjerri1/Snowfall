//! Snow module for flakes, piles, physics, and drawing.

use crate::geometry::Segment;
use rand::seq::SliceRandom;
use rand::Rng;
use std::collections::{HashMap, HashSet};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, PixmapMut, Stroke, Transform};

pub const GROUND_ID: isize = -1;

pub fn is_floor_like(owner: Option<isize>) -> bool {
    owner.is_none() || owner.is_some_and(|id| id < 0)
}

/// True for the ground (bottom edge) pile of any monitor: `GROUND_ID` or an odd id from `ground_owner`.
pub fn is_ground(owner: Option<isize>) -> bool {
    owner.is_some_and(|id| id < 0 && id % 2 != 0)
}

/// Owner id of the dock (taskbar-level floor) pile of monitor `i`. Monitor 0 keeps the legacy `None`.
pub fn dock_owner(i: usize) -> Option<isize> {
    if i == 0 {
        None
    } else {
        Some(-(2 + 2 * i as isize))
    }
}

/// Owner id of the ground (bottom edge) pile of monitor `i`. Monitor 0 keeps the legacy `GROUND_ID`.
pub fn ground_owner(i: usize) -> Option<isize> {
    if i == 0 {
        Some(GROUND_ID)
    } else {
        Some(-(3 + 2 * i as isize))
    }
}

const MAX_SLOPE: f32 = 2.2;
const ACCUMULATION: f32 = 1.8;
/// Radius (px) of a window's rounded top corners, which the snow's bed follows down at its ends, until the backend
/// tells the actual one (see `Snow::set_corner_radius`): Windows 11's 8 px at 125% scaling.
const CORNER_RADIUS: f32 = 10.0;
/// Superellipse exponent of those corners (2 is a circular arc).
const CORNER_EXPONENT: f32 = 2.0;
/// How much steeper (per 2 px column) snow may lie where its bed falls away down a rounded corner: it clings to it.
const CLING_SLOPE: f32 = 2.8;
/// Columns at each end of a window's pile relaxed every step, so snow keeps flowing to the ends and off them.
const END_RELAX_COLS: usize = 16;
/// Snow (height units) collected at an end before it drops off as lumps.
const SPILL_RELEASE: f32 = 0.75;
const PLOW_FRAC: f32 = 0.15;
/// Cursor speed (px/s) from which plowed snow starts to fly off as flakes instead of being pushed along.
const FLING_MIN_SPEED: f32 = 600.0;
/// Cursor speed (px/s) from which snow that does not fit on the plowed heap is tossed off as flakes; below it the
/// heap only packs it.
const TOSS_MIN_SPEED: f32 = 300.0;
/// Most flakes one brush step throws.
const MAX_THROWN_PER_STEP: usize = 80;
/// Snow (height units) that one thrown flake carries.
const SNOW_PER_THROWN_FLAKE: f32 = 0.5;
/// Most extra flakes (thrown, scattered, falling off edges) in the air at once.
const MAX_EXTRA_FLAKES: usize = 1500;
/// Seconds snow thrown by the cursor ignores its own window, long enough to clear the snow beside where it was
/// picked up; after that it may land on that window again.
const BRUSH_THROW_SKIP_TIME: f32 = 0.25;
const CLEAR_FRONT_SPEED: f32 = 1000.0;
const CLEAR_GUST_WIND: f32 = 1250.0;
const CLEAR_SWIRL_SPEED: f32 = 500.0;
const CLEAR_SWIRL_RATE: f32 = 5.0;
/// Gravity (px/s²) the snow on a window feels in the window's frame; the window must decelerate harder than this
/// for its snow to leave it.
const HOP_GRAVITY: f32 = 2600.0;
/// Share of the window's acceleration that is passed on to the snow resting on it.
const HOP_COUPLING: f32 = 0.5;
/// Launch speed (px/s) below which the snow stays on the window.
const HOP_MIN_SPEED: f32 = 150.0;
/// Fastest launch (px/s); with `HOP_SETTLE` the flakes rise about 150 px.
const HOP_MAX_SPEED: f32 = 650.0;
/// Snow depth (px) that turns into one falling flake when a pile goes away.
const RELEASE_SNOW_PER_FLAKE: f32 = 1.2;
/// Most flakes one scatter may create.
const SCATTER_MAX_FLAKES: usize = 600;
/// How quickly (1/s) the extra velocity of snow thrown off a window fades into a normal fall.
const THROWN_SETTLE: f32 = 7.0;
/// How quickly (1/s) the upward speed of snow hopping off a window that stopped rising fades: slowly enough that
/// it flies well up and takes its time coming back down. (Kept apart from `DEFAULT_SETTLE`, which the tests use to
/// tell hopping snow from other extra flakes.)
const HOP_SETTLE: f32 = 2.4;
/// How quickly (1/s) the extra velocity of other pushed snow fades.
const DEFAULT_SETTLE: f32 = 2.5;

/// Radius (px) of the cursor's brush.
const BRUSH_RADIUS: f32 = 12.0;
/// Radius (px) of the solid core of the cursor: snow does not stand inside it while the cursor sits at the surface.
const CURSOR_CORE: f32 = 8.0;
/// Share of the snow inside the core that the cursor pushes aside per brush step, so it gives way gradually.
const CORE_FRAC: f32 = 0.25;
/// Share of the way to its settled shape the snow moves per brush step as it closes over a buried cursor.
const SINK_SETTLE_FRAC: f32 = 0.02;

/// True when a resting or sinking cursor has gone into a drift: its top is below the snow around the brush. Such a
/// cursor is covered over instead of digging a shaft up to the surface.
fn cursor_buried(heights: &[f32], bed: &[f32], x_start: f32, base: f32, cx: f32, cy: f32) -> bool {
    // The mean surface (screen y) of the snow around the brush, which lies lower on a rounded corner's bed.
    let (mut sum, mut n) = (0.0f32, 0usize);
    for (i, &h) in heights.iter().enumerate() {
        let dx = (x_start + i as f32 * 2.0 + 1.0 - cx).abs();
        if (BRUSH_RADIUS..BRUSH_RADIUS + 12.0).contains(&dx) {
            sum += base + bed.get(i).copied().unwrap_or(0.0) - h;
            n += 1;
        }
    }
    n > 0 && cy - CURSOR_CORE > sum / n as f32 + 2.0
}

/// The part of a window pile under the cursor's solid core: for each column `lo..lo + limits.len()` the
/// highest the snow can stand there, the bottom of the disc (0 where the disc reaches the base line). The cursor
/// is a solid: snow does not land on it or slide into it past that line, but it may lean against the disc, so a
/// resting cursor leaves a round dent.
struct CursorDisc {
    lo: usize,
    limits: Vec<f32>,
}

impl CursorDisc {
    /// `base` is the window's top edge; `bed` lowers it at the rounded corners (see `corner_bed`).
    fn new(
        heights: &[f32],
        bed: &[f32],
        x_start: f32,
        base: f32,
        (cx, cy, pushing): (f32, f32, bool),
    ) -> Option<Self> {
        if !pushing && cursor_buried(heights, bed, x_start, base, cx, cy) {
            return None;
        }
        let r = CURSOR_CORE;
        let len = heights.len();
        let first = ((cx - r - x_start) / 2.0).floor().max(0.0) as usize;
        let last = (((cx + r - x_start) / 2.0).ceil().max(0.0) as usize).min(len);
        let mut lo = None;
        let mut limits = Vec::new();
        for i in first..last {
            let base = base + bed.get(i).copied().unwrap_or(0.0);
            let dx = x_start + i as f32 * 2.0 + 1.0 - cx;
            let s = (r * r - dx * dx).max(0.0).sqrt();
            if dx.abs() >= r || cy - s > base {
                if lo.is_some() {
                    break;
                }
                continue;
            }
            lo.get_or_insert(i);
            limits.push((base - (cy + s)).max(0.0));
        }
        lo.map(|lo| Self { lo, limits })
    }

    fn limit(&self, i: usize) -> Option<f32> {
        i.checked_sub(self.lo)
            .and_then(|k| self.limits.get(k))
            .copied()
    }

    /// The columns covered, inclusive.
    fn range(&self) -> (usize, usize) {
        (self.lo, self.lo + self.limits.len() - 1)
    }
}

/// Mass-conserving 1-2-1 blur of `heights[lo..=hi]`, `passes` times. The end columns trade snow only with
/// their neighbours inside the range, so the total stays the same and no column rises above the local maximum.
fn smooth_range(heights: &mut [f32], lo: usize, hi: usize, passes: usize) {
    let len = heights.len();
    if len < 3 {
        return;
    }
    let start = lo.min(len - 1);
    let end = hi.min(len - 1);
    if end < start + 2 {
        return;
    }
    let mut buf = heights[start..=end].to_vec();
    for _ in 0..passes {
        let src = buf.clone();
        let n = src.len();
        for i in 0..n {
            let l = if i > 0 { src[i - 1] } else { src[i] };
            let r = if i + 1 < n { src[i + 1] } else { src[i] };
            buf[i] = 0.25 * l + 0.5 * src[i] + 0.25 * r;
        }
    }
    heights[start..=end].copy_from_slice(&buf);
}

fn relax_range(heights: &mut [f32], lo: usize, hi: usize, max_slope: f32) -> bool {
    relax_range_around(heights, lo, hi, max_slope, None, &[])
}

/// How far (px) the bed under each of `len` 2 px columns of a window's snow drops below the window's top edge: zero
/// along the edge, following rounded corners of `radius` down at both ends.
fn corner_bed(len: usize, radius: f32) -> Vec<f32> {
    let span = len as f32 * 2.0;
    (0..len)
        .map(|i| {
            let x = i as f32 * 2.0 + 1.0;
            let inset = x.min(span - x);
            if inset >= radius {
                return 0.0;
            }
            let u = 1.0 - inset / radius;
            radius
                * (1.0
                    - (1.0 - u.powf(CORNER_EXPONENT))
                        .max(0.0)
                        .powf(1.0 / CORNER_EXPONENT))
        })
        .collect()
}

/// `relax_range` around the cursor: snow slides into the columns under it only up to the bottom of the disc. With a
/// `bed` (see `corner_bed`) slopes are measured on the snow's surface over it, and snow clings to a bed falling away
/// down a rounded corner by up to `CLING_SLOPE` more, so it follows the corner down.
fn relax_range_around(
    heights: &mut [f32],
    lo: usize,
    hi: usize,
    max_slope: f32,
    disc: Option<&CursorDisc>,
    bed: &[f32],
) -> bool {
    let drop = |i: usize| bed.get(i).copied().unwrap_or(0.0);
    let room = |heights: &[f32], i: usize| {
        disc.and_then(|d| d.limit(i))
            .map_or(f32::MAX, |l| (l - heights[i]).max(0.0))
    };
    let len = heights.len();
    if len < 2 {
        return false;
    }
    let start = lo.min(hi).min(len - 1);
    let end = lo.max(hi).min(len - 1);
    if start >= end {
        return false;
    }
    let orig = heights.to_vec();

    // Sweep 1: left-to-right
    for i in start..end {
        let d = (heights[i] - drop(i)) - (heights[i + 1] - drop(i + 1));
        let fall = drop(i + 1) - drop(i);
        let ahead = max_slope + fall.clamp(0.0, CLING_SLOPE);
        let behind = max_slope + (-fall).clamp(0.0, CLING_SLOPE);
        if d > ahead {
            let m = ((d - ahead) * 0.5)
                .min(heights[i])
                .min(room(heights, i + 1));
            heights[i] -= m;
            heights[i + 1] += m;
        } else if d < -behind {
            let m = ((-d - behind) * 0.5)
                .min(heights[i + 1])
                .min(room(heights, i));
            heights[i] += m;
            heights[i + 1] -= m;
        }
    }

    // Sweep 2: right-to-left
    for i in (start..end).rev() {
        let d = (heights[i] - drop(i)) - (heights[i + 1] - drop(i + 1));
        let fall = drop(i + 1) - drop(i);
        let ahead = max_slope + fall.clamp(0.0, CLING_SLOPE);
        let behind = max_slope + (-fall).clamp(0.0, CLING_SLOPE);
        if d > ahead {
            let m = ((d - ahead) * 0.5)
                .min(heights[i])
                .min(room(heights, i + 1));
            heights[i] -= m;
            heights[i + 1] += m;
        } else if d < -behind {
            let m = ((-d - behind) * 0.5)
                .min(heights[i + 1])
                .min(room(heights, i));
            heights[i] += m;
            heights[i + 1] -= m;
        }
    }

    let mut changed = false;
    for i in 0..len {
        if (heights[i] - orig[i]).abs() > 0.01 {
            changed = true;
            break;
        }
    }
    changed
}

/// `rect` moved by `shift` (x, y).
/// The wind (px/s, positive to the right) at simulated time `t` seconds.
fn global_wind(t: f64) -> f32 {
    ((t * 0.6).sin() * 20.0 + (t * 0.25).sin() * 35.0) as f32
}

pub fn shift_rect(rect: tiny_skia::Rect, shift: (f32, f32)) -> tiny_skia::Rect {
    tiny_skia::Rect::from_ltrb(
        rect.left() + shift.0,
        rect.top() + shift.1,
        rect.right() + shift.0,
        rect.bottom() + shift.1,
    )
    .unwrap_or(rect)
}

pub fn bgra(r: f32, g: f32, b: f32, a: f32) -> Color {
    Color::from_rgba(b, g, r, a).unwrap()
}

pub struct Flake {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub bvx: f32,
    pub bvy: f32,
    pub r: f32,
    pub alpha: f32,
    pub sway_phase: f32,
    pub depth: f32,
    pub bucket_idx: usize,
    pub fade: f32,
    pub fade_target: f32,
    pub extra: bool,
    pub ballistic: f32,
    pub skip_owner: isize,
    /// Seconds left during which the flake does not land on `skip_owner`; infinite for snow shaken off a
    /// dragged window.
    pub skip_for: f32,
    /// Rate (1/s) at which `bvx`/`bvy` fade away.
    pub settle: f32,
}

pub struct Pile {
    pub x_start: f32,
    pub y: f32,
    pub heights: Vec<f32>,
    pub dirty: bool,
    pub cached_intervals: Vec<(f32, f32)>,
    pub cached_shadow_path: Option<tiny_skia::Path>,
    pub cached_body_path: Option<tiny_skia::Path>,
    pub cached_top_path: Option<tiny_skia::Path>,
    pub cached_shader: Option<tiny_skia::Shader<'static>>,
    /// Upward speed (px/s) the snow is gaining relative to its window while the window decelerates, see
    /// `Snow::step_hops`.
    pub launch: f32,
    /// Upward speed of the window under the pile in the previous step (px/s).
    pub surface_up: f32,
    /// How far the bed under each column drops below the top edge, see `corner_bed`; empty for floor piles.
    pub bed: Vec<f32>,
    /// Snow that slid off the left and right ends and has not dropped off as lumps yet.
    pub spill: [f32; 2],
    /// Radius of the window's rounded corners the bed follows.
    pub corner: f32,
}

impl Pile {
    /// How far the bed under column `i` drops below the pile's base line.
    fn drop(&self, i: usize) -> f32 {
        self.bed.get(i).copied().unwrap_or(0.0)
    }
}

impl Pile {
    pub fn update_cache(
        &mut self,
        owner: Option<isize>,
        owner_data: &HashMap<Option<isize>, OwnerData>,
    ) {
        let intervals = if is_floor_like(owner) {
            vec![(self.x_start, self.x_start + self.heights.len() as f32 * 2.0)]
        } else {
            owner_data
                .get(&owner)
                .map(|d| d.visible_intervals.clone())
                .unwrap_or_default()
        };

        if self.heights.is_empty() || intervals.is_empty() {
            self.cached_shadow_path = None;
            self.cached_body_path = None;
            self.cached_top_path = None;
            self.cached_shader = None;
            self.cached_intervals = intervals;
            self.dirty = false;
            return;
        }

        if !self.dirty && self.cached_intervals == intervals {
            return;
        }

        let mut shadow_pb = PathBuilder::new();
        let mut body_pb = PathBuilder::new();
        let mut top_pb = PathBuilder::new();

        let mut max_run_h = 0.0f32;
        let mut run_start_x_all = 0.0f32;

        let mut i = 0;
        while i < self.heights.len() {
            let col_x = self.x_start + i as f32 * 2.0 + 1.0;
            let h = self.heights[i];
            let is_visible =
                h > 0.05 && intervals.iter().any(|&(v1, v2)| col_x >= v1 && col_x <= v2);

            if !is_visible {
                i += 1;
                continue;
            }

            let start_idx = i;
            let mut end_idx = i;
            let mut max_h = h;

            while end_idx + 1 < self.heights.len() {
                let next_i = end_idx + 1;
                let next_col_x = self.x_start + next_i as f32 * 2.0 + 1.0;
                let next_h = self.heights[next_i];
                let next_visible = next_h > 0.05
                    && intervals
                        .iter()
                        .any(|&(v1, v2)| next_col_x >= v1 && next_col_x <= v2);
                if next_visible {
                    end_idx = next_i;
                    if next_h > max_h {
                        max_h = next_h;
                    }
                } else {
                    break;
                }
            }

            if max_h > max_run_h {
                max_run_h = max_h;
                run_start_x_all = self.x_start + start_idx as f32 * 2.0;
            }

            let run_start_x = self.x_start + start_idx as f32 * 2.0;
            let run_end_x = self.x_start + (end_idx + 1) as f32 * 2.0;
            // The snow lies on its bed, which follows a window's rounded corners down at its ends.
            let bed_y = |idx: usize| self.y + self.drop(idx);
            let top_y = |idx: usize| bed_y(idx) - self.heights[idx];
            let col_x = |idx: usize| self.x_start + idx as f32 * 2.0 + 1.0;
            let first_x = run_start_x;
            let first_y = top_y(start_idx);

            // At a window's own end the snow comes down the side all the way to the bottom of the rounded corner,
            // so no sliver of the corner shows between them.
            let corner = |at_end: bool, idx: usize| {
                if at_end && !self.bed.is_empty() && self.corner > 0.0 {
                    self.y + self.corner
                } else {
                    bed_y(idx)
                }
            };
            let left_y = corner(start_idx == 0, start_idx);
            let right_y = corner(end_idx + 1 == self.heights.len(), end_idx);
            for (pb, dy) in [(&mut shadow_pb, 2.0), (&mut body_pb, 0.0)] {
                pb.move_to(run_start_x, left_y + dy);
                pb.line_to(first_x, first_y + dy);
                for idx in start_idx..=end_idx {
                    pb.line_to(col_x(idx), top_y(idx) + dy);
                }
                pb.line_to(run_end_x, top_y(end_idx) + dy);
                pb.line_to(run_end_x, right_y + dy);
                for idx in (start_idx..=end_idx).rev() {
                    pb.line_to(col_x(idx), bed_y(idx) + dy);
                }
                pb.close();
            }

            top_pb.move_to(first_x, first_y);
            for idx in start_idx..=end_idx {
                top_pb.line_to(col_x(idx), top_y(idx));
            }

            i = end_idx + 1;
        }

        self.cached_shadow_path = shadow_pb.finish();
        self.cached_body_path = body_pb.finish();
        self.cached_top_path = top_pb.finish();

        if max_run_h > 0.0 {
            let top_y = self.y - max_run_h;
            if let Some(shader) = tiny_skia::LinearGradient::new(
                tiny_skia::Point::from_xy(run_start_x_all, top_y),
                tiny_skia::Point::from_xy(run_start_x_all, self.y),
                vec![
                    tiny_skia::GradientStop::new(0.0, bgra(1.0, 1.0, 1.0, 1.0)),
                    tiny_skia::GradientStop::new(
                        1.0,
                        bgra(230.0 / 255.0, 238.0 / 255.0, 250.0 / 255.0, 1.0),
                    ),
                ],
                tiny_skia::SpreadMode::Pad,
                Transform::identity(),
            ) {
                self.cached_shader = Some(shader);
            }
        } else {
            self.cached_shader = None;
        }

        self.cached_intervals = intervals;
        self.dirty = false;
    }
}

pub struct OwnerData {
    pub y: f32,
    pub full_left: f32,
    pub full_right: f32,
    pub visible_intervals: Vec<(f32, f32)>,
}

pub struct Sprite {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

pub struct BrushDiagnostics {
    pub snow_removed: f32,
    pub berm_mass: f32,
    pub curtain_mass: f32,
    pub thrown_spawned: usize,
    pub speed_sum: f32,
    pub speed_count: usize,
    pub last_steps: usize,
    pub cursor_moved: bool,
}

pub struct Snow {
    pub flakes: Vec<Flake>,
    pub width: f32,
    pub height: f32,
    pub piles: HashMap<Option<isize>, Pile>,
    pub target_flake_count: usize,
    pub owner_data: HashMap<Option<isize>, OwnerData>,
    /// Seconds of simulated time, for the wind. An `f64`: an `f32` this large rounds a frame's `dt` away after
    /// about a day and a half at 144 Hz, and the wind would stop changing.
    pub wind_time: f64,
    pub sprites: Vec<Sprite>,
    pub scratch_current_owners: HashSet<Option<isize>>,
    pub scratch_spawn_actions: Vec<(f32, f32, f32, f32, isize)>,
    pub scratch_curtain_actions: Vec<(f32, f32, f32, f32)>,
    pub scratch_valid_cols: Vec<usize>,
    pub scratch_remove_indices: Vec<usize>,
    pub flake_opacity: f32,
    pub seeded: bool,
    pub height_limit: bool,
    pub strength: f32,
    pub brush_diag: Option<BrushDiagnostics>,
    pub window_rects: Vec<(isize, tiny_skia::Rect)>,
    /// Paused: flakes stay where they are unless a "Clear snow" sweep blows them away.
    pub frozen: bool,
    pub clearing: bool,
    pub clear_front: f32,
    pub clear_gust: f32,
    pub clear_hold: bool,
    pub clear_hold_time: f32,
    pub refill_from_top: bool,
    pub clear_dir: f32,
    /// The window being dragged and its upward speed (px/s), see `set_dragged`.
    pub dragged: Option<(isize, f32)>,
    /// Where the cursor's brush was last applied, see `CursorDisc`.
    cursor: Option<(f32, f32, bool)>,
    /// Radius of windows' rounded corners, see `set_corner_radius`.
    corner_radius: f32,
    /// False once the snowfall is stopped: flakes already in the air finish falling, no new ones appear, and
    /// the snow that has landed stays. See `set_snowing`.
    snowing: bool,
    /// Set by `update`, see `is_still`.
    still: bool,
}

impl Snow {
    pub fn get_bucket_idx(r: f32) -> usize {
        let t = (r - 0.8) / (4.0 - 0.8);
        (t * 7.0).round().clamp(0.0, 7.0) as usize
    }

    fn landing_cap(height_limit: bool, owner: Option<isize>, pile_y: f32) -> f32 {
        if height_limit {
            if is_floor_like(owner) {
                36.0
            } else {
                16.0
            }
        } else {
            (pile_y - 8.0).max(36.0)
        }
    }

    fn add_capped(h: f32, add: f32, cap: f32) -> f32 {
        if h >= cap {
            h
        } else {
            (h + add).min(cap)
        }
    }

    fn hard_cap(height_limit: bool, owner: Option<isize>, pile_y: f32) -> f32 {
        if height_limit {
            if is_floor_like(owner) {
                60.0
            } else {
                32.0
            }
        } else {
            (pile_y - 8.0).max(36.0)
        }
    }

    pub fn new(width: f32, height: f32, count: usize) -> Self {
        let mut rng = rand::thread_rng();
        let mut flakes = Vec::with_capacity(count);
        let sprites = Self::create_sprites();

        for _ in 0..count {
            let depth = rng.gen_range(0.0..1.0);
            let x = rng.gen_range(0.0..width);
            let y = rng.gen_range(0.0..height);
            flakes.push(Self::flake_at_depth(&mut rng, x, y, depth));
        }

        Self {
            flakes,
            width,
            height,
            piles: HashMap::new(),
            target_flake_count: count,
            owner_data: HashMap::new(),
            wind_time: 0.0,
            sprites,
            scratch_current_owners: HashSet::new(),
            scratch_spawn_actions: Vec::new(),
            scratch_curtain_actions: Vec::new(),
            scratch_valid_cols: Vec::new(),
            scratch_remove_indices: Vec::new(),
            flake_opacity: 1.0,
            seeded: false,
            height_limit: true,
            strength: 1.0,
            brush_diag: None,
            window_rects: Vec::new(),
            frozen: false,
            clearing: false,
            clear_front: 0.0,
            clear_gust: 0.0,
            clear_hold: false,
            clear_hold_time: 0.0,
            refill_from_top: false,
            snowing: true,
            clear_dir: 1.0,
            dragged: None,
            cursor: None,
            corner_radius: CORNER_RADIUS,
            still: false,
        }
    }

    /// A regular falling flake at `depth` (0 = far, 1 = near): size, speed and opacity all follow from the depth.
    fn flake_at_depth(rng: &mut impl Rng, x: f32, y: f32, depth: f32) -> Flake {
        let r = if depth < 0.5 {
            rng.gen_range(0.8..1.5)
        } else {
            rng.gen_range(2.5..4.0)
        };
        Flake {
            x,
            y,
            vx: rng.gen_range(-10.0..10.0),
            vy: 40.0 + depth * 100.0,
            bvx: 0.0,
            bvy: 0.0,
            r,
            alpha: 0.3 + depth * 0.65,
            sway_phase: rng.gen_range(0.0..std::f32::consts::TAU),
            depth,
            bucket_idx: Self::get_bucket_idx(r),
            fade: 1.0,
            fade_target: 1.0,
            extra: false,
            ballistic: 0.0,
            skip_owner: 0,
            skip_for: f32::INFINITY,
            settle: DEFAULT_SETTLE,
        }
    }

    /// A regular flake from the near half of the depth range. Snow that leaves a window pile uses it, so it looks
    /// and falls exactly like the snow already in the air in front of the windows.
    fn near_flake(rng: &mut impl Rng, x: f32, y: f32) -> Flake {
        let depth = rng.gen_range(0.5..1.0);
        Self::flake_at_depth(rng, x, y, depth)
    }

    pub fn enable_brushlog(&mut self, enabled: bool) {
        if enabled {
            self.brush_diag = Some(BrushDiagnostics {
                snow_removed: 0.0,
                berm_mass: 0.0,
                curtain_mass: 0.0,
                thrown_spawned: 0,
                speed_sum: 0.0,
                speed_count: 0,
                last_steps: 1,
                cursor_moved: false,
            });
        } else {
            self.brush_diag = None;
        }
    }

    pub fn reset_brush_diag(&mut self) {
        if let Some(ref mut d) = self.brush_diag {
            d.snow_removed = 0.0;
            d.berm_mass = 0.0;
            d.curtain_mass = 0.0;
            d.thrown_spawned = 0;
            d.speed_sum = 0.0;
            d.speed_count = 0;
            d.cursor_moved = false;
        }
    }

    pub fn max_pile_height_under_cursor(
        &self,
        cx: f32,
        cy: f32,
        win_rects: &[(isize, tiny_skia::Rect)],
    ) -> f32 {
        let mut found_hwnd = None;
        for &(hwnd, ref rect) in win_rects.iter().rev() {
            if cx >= rect.x()
                && cx <= rect.x() + rect.width()
                && cy >= rect.y()
                && cy <= rect.y() + rect.height()
            {
                found_hwnd = Some(hwnd);
                break;
            }
        }

        if let Some(hwnd) = found_hwnd {
            return self
                .piles
                .get(&Some(hwnd))
                .map(|pile| pile.heights.iter().cloned().fold(0.0f32, f32::max))
                .unwrap_or(0.0);
        }

        let mut best: Option<(f32, Option<isize>)> = None;
        for (owner, data) in &self.owner_data {
            if !is_floor_like(*owner) || cx < data.full_left || cx > data.full_right {
                continue;
            }
            let dist = (data.y - cy).abs();
            if best.is_none_or(|(d, _)| dist < d) {
                best = Some((dist, *owner));
            }
        }

        match best.and_then(|(_, owner)| self.piles.get(&owner)) {
            Some(pile) => pile.heights.iter().cloned().fold(0.0f32, f32::max),
            None => 0.0,
        }
    }

    /// Starts a "Clear" sweep. While one is still running, another request is ignored: it would restart the wave
    /// from the edge and cut the running one off.
    pub fn start_clear(&mut self) {
        if self.is_clearing() {
            return;
        }
        let dir: f32 = if rand::thread_rng().gen_bool(0.5) {
            1.0
        } else {
            -1.0
        };
        self.clear_dir = dir;
        self.clearing = true;
        self.clear_front = if dir > 0.0 { 0.0 } else { self.width };
        self.clear_gust = 1.0;
        self.clear_hold = true;
        self.clear_hold_time = 0.0;
    }

    /// True while a "Clear snow" sweep is running, including its wait for the swept flakes to leave.
    pub fn is_clearing(&self) -> bool {
        self.clearing || self.clear_hold
    }

    pub fn seed_initial_piles(&mut self) {
        if self.seeded {
            return;
        }
        self.seeded = true;
        let mut rng = rand::thread_rng();

        for (owner, pile) in self.piles.iter_mut() {
            let len = pile.heights.len();
            // The ground starts bare and only fills with snow that actually falls on it.
            if len == 0 || is_ground(*owner) {
                continue;
            }
            let (min_h, max_h) = if is_floor_like(*owner) {
                (5.0, 9.0)
            } else {
                (2.0, 4.0)
            };

            let spacing = 12;
            let num_controls = len.div_ceil(spacing) + 1;
            let mut controls = Vec::with_capacity(num_controls);
            for _ in 0..num_controls {
                controls.push(rng.gen_range(min_h..max_h));
            }

            for (i, h) in pile.heights.iter_mut().enumerate().take(len) {
                let seg_idx = i / spacing;
                let t = (i % spacing) as f32 / spacing as f32;
                let st = t * t * (3.0 - 2.0 * t);
                let h1 = controls[seg_idx];
                let h2 = controls[(seg_idx + 1).min(num_controls - 1)];
                *h = h1 * (1.0 - st) + h2 * st;
            }

            relax_range(&mut pile.heights, 0, len, MAX_SLOPE);
            pile.dirty = true;
        }
    }

    #[allow(clippy::chunks_exact_to_as_chunks)]
    fn create_sprites() -> Vec<Sprite> {
        let mut sprites = Vec::with_capacity(128);
        for i in 0..8 {
            let r = 0.8 + i as f32 * (3.2 / 7.0);
            let size = ((r * 2.0).ceil() as u32 + 4).max(4);
            let mut base_sprite = Pixmap::new(size, size).unwrap();
            let center = size as f32 / 2.0;

            let radial_shader = tiny_skia::RadialGradient::new(
                tiny_skia::Point::from_xy(center, center),
                tiny_skia::Point::from_xy(center, center),
                r,
                vec![
                    tiny_skia::GradientStop::new(0.0, bgra(1.0, 1.0, 1.0, 1.0)),
                    tiny_skia::GradientStop::new(1.0, bgra(1.0, 1.0, 1.0, 0.0)),
                ],
                tiny_skia::SpreadMode::Pad,
                Transform::identity(),
            );

            let mut pb = PathBuilder::new();
            pb.push_circle(center, center, r);
            if let Some(path) = pb.finish() {
                let mut paint = Paint::default();
                if let Some(shader) = radial_shader {
                    paint.shader = shader;
                }
                base_sprite.fill_path(
                    &path,
                    &paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }

            let base_data = base_sprite.data();
            for a_lvl in 0..16 {
                let factor = a_lvl as f32 / 15.0;
                let mut scaled_data = vec![0u8; base_data.len()];
                for (j, chunk) in base_data.chunks_exact(4).enumerate() {
                    let b = chunk[0] as f32 * factor + 0.5;
                    let g = chunk[1] as f32 * factor + 0.5;
                    let r_chan = chunk[2] as f32 * factor + 0.5;
                    let a = chunk[3] as f32 * factor + 0.5;
                    scaled_data[j * 4] = b as u8;
                    scaled_data[j * 4 + 1] = g as u8;
                    scaled_data[j * 4 + 2] = r_chan as u8;
                    scaled_data[j * 4 + 3] = a as u8;
                }
                sprites.push(Sprite {
                    width: size,
                    height: size,
                    data: scaled_data,
                });
            }
        }
        sprites
    }

    pub fn release_owner(&mut self, owner: isize) {
        let key = Some(owner);
        if let Some(pile) = self.piles.remove(&key) {
            let columns: Vec<_> = pile
                .heights
                .iter()
                .enumerate()
                .map(|(i, &h)| (pile.x_start + i as f32 * 2.0 + 1.0, pile.y, h))
                .collect();
            Self::release_snow(&mut self.flakes, &columns, &mut rand::thread_rng());
        }
        self.owner_data.remove(&key);
    }

    /// Turns the snow of a pile that goes away into falling flakes. `columns` are `(x, base y, height)`. The number
    /// of flakes per column follows the snow depth, so even a thin layer falls, and the extra-flake budget is spread
    /// over the whole width instead of running out part of the way along it.
    fn release_snow(flakes: &mut Vec<Flake>, columns: &[(f32, f32, f32)], rng: &mut impl Rng) {
        let mut spawns = Vec::new();
        for &(x, base_y, h) in columns {
            if h <= 0.05 {
                continue;
            }
            // About one flake per RELEASE_SNOW_PER_FLAKE px of depth, at most two per column; the fraction is a chance.
            let expected = (h / RELEASE_SNOW_PER_FLAKE).min(2.0);
            let count =
                expected.floor() as usize + usize::from(rng.gen_bool(expected.fract() as f64));
            for _ in 0..count {
                spawns.push((x, base_y - rng.gen_range(0.0..h)));
            }
        }
        // A window going away is a one-off: its snow may briefly take the air past the usual cap, so a deep layer
        // falls as a whole instead of vanishing.
        let extra = flakes.iter().filter(|f| f.extra).count();
        let room = (MAX_EXTRA_FLAKES * 2).saturating_sub(extra);
        if spawns.len() > room {
            // A random subset keeps the flakes spread over the whole width.
            spawns.shuffle(rng);
            spawns.truncate(room);
        }
        for (x, y) in spawns {
            let mut flake = Self::near_flake(rng, x, y);
            flake.extra = true;
            flakes.push(flake);
        }
    }

    /// Snow shaken off a dragged window: a regular flake with the throw as an extra velocity that fades out
    /// (no ballistic gravity), after which it drifts down like any other flake.
    pub fn spawn_thrown(&mut self, x: f32, y: f32, bvx: f32, bvy: f32, skip_owner: isize) {
        let extra_count = self.flakes.iter().filter(|f| f.extra).count();
        if extra_count >= MAX_EXTRA_FLAKES {
            return;
        }
        let mut flake = Self::near_flake(&mut rand::thread_rng(), x, y);
        flake.bvx = bvx;
        flake.bvy = bvy;
        flake.extra = true;
        flake.skip_owner = skip_owner;
        flake.settle = THROWN_SETTLE;
        self.flakes.push(flake);
    }

    pub fn spawn_brush_thrown(&mut self, x: f32, y: f32, bvx: f32, bvy: f32, skip_owner: isize) {
        let extra_count = self.flakes.iter().filter(|f| f.extra).count();
        if extra_count >= MAX_EXTRA_FLAKES {
            return;
        }
        let mut rng = rand::thread_rng();
        let r = rng.gen_range(1.4..2.8);
        let bucket_idx = Self::get_bucket_idx(r);
        let depth = 0.8;
        let vy = 40.0 + depth * 100.0;
        let vx = rng.gen_range(-10.0..10.0);
        let alpha = 0.9;
        let sway_phase = rng.gen_range(0.0..std::f32::consts::TAU);
        let ballistic = rng.gen_range(0.9..1.4);

        self.flakes.push(Flake {
            x,
            y,
            vx,
            vy,
            bvx,
            bvy,
            r,
            alpha,
            sway_phase,
            depth,
            bucket_idx,
            fade: 1.0,
            fade_target: 1.0,
            extra: true,
            ballistic,
            skip_owner,
            skip_for: BRUSH_THROW_SKIP_TIME,
            settle: DEFAULT_SETTLE,
        });
    }

    /// Snow sliding off a window's end, `amount` of it: one to six lumps drop off the edge at `y`, the surface there,
    /// barely pushed outward, and fall down along the window's side.
    pub fn spawn_curtain(&mut self, edge_x: f32, y: f32, outward: f32, amount: f32) {
        // Deep snow spills off a window's edges all the time; it may use only a quarter of the extra-flake
        // budget, so there are always flakes left for snow the cursor throws and for snow falling off a closed
        // window.
        let extra_count = self.flakes.iter().filter(|f| f.extra).count();
        if extra_count >= MAX_EXTRA_FLAKES / 4 {
            return;
        }
        let mut rng = rand::thread_rng();
        let count = ((amount * 2.0 / 3.0).round() as usize).clamp(1, 6);
        for _ in 0..count {
            let r = rng.gen_range(1.8..3.0);
            let depth = 0.8;
            self.flakes.push(Flake {
                x: edge_x + outward * rng.gen_range(0.75..1.25),
                y: y + rng.gen_range(0.0..2.0),
                vx: 0.0,
                vy: 40.0 + depth * 100.0,
                bvx: outward * 6.0 + rng.gen_range(-12.0..12.0),
                bvy: -15.0 + rng.gen_range(-10.0..8.0),
                r,
                alpha: 0.9,
                sway_phase: rng.gen_range(0.0..std::f32::consts::TAU),
                depth,
                bucket_idx: Self::get_bucket_idx(r),
                fade: 1.0,
                fade_target: 1.0,
                extra: true,
                ballistic: rng.gen_range(1.2..1.6),
                skip_owner: 0,
                skip_for: f32::INFINITY,
                settle: DEFAULT_SETTLE,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn distribute_berm(
        berm_amt: f32,
        start_c: isize,
        step: isize,
        pile_heights: &mut [f32],
        min_c_ref: &mut usize,
        max_c_ref: &mut usize,
        full_l: f32,
        full_r: f32,
        base_y: f32,
        scratch_curtain_actions: &mut Vec<(f32, f32, f32, f32)>,
        scratch_spawn_actions: &mut Vec<(f32, f32, f32, f32, isize)>,
        total_spawned: &mut usize,
        max_spawn: usize,
        max_allowed: f32,
        diag: &mut Option<BrushDiagnostics>,
        w_cols: usize,
        skip_owner: isize,
        cx: f32,
        speed: f32,
        dir: i32,
        pile_x_start: f32,
    ) -> f32 {
        let mut rng = rand::thread_rng();
        let mut sum_weights = 0.0f32;
        let mut weights = vec![0.0f32; w_cols];
        for (k, weight) in weights.iter_mut().enumerate().take(w_cols) {
            let w = 0.5 * (1.0 + (std::f32::consts::PI * k as f32 / w_cols as f32).cos());
            *weight = w;
            sum_weights += w;
        }
        if sum_weights > 0.0 {
            for w in &mut weights {
                *w /= sum_weights;
            }
        }

        let len = pile_heights.len() as isize;
        // A brisk stroke tosses the snow that does not fit on a heap column while there are flakes left for it;
        // otherwise it fills the other heap columns that still have room, and only on a slow stroke is the rest
        // packed away. Either way the snow further ahead keeps its shape until the heap reaches it.
        let throws = speed >= TOSS_MIN_SPEED;
        // The cap falls off ahead of the plow, so the heap is a mound sloping away from the cursor.
        let col_cap = |k: usize| {
            let ahead = k as f32 / w_cols as f32;
            max_allowed * (0.6 + 0.4 * (1.0 - ahead * ahead))
        };
        let mut spare = 0.0f32;
        for (k, &w) in weights.iter().enumerate() {
            let amt = berm_amt * w;
            let target_col = start_c + (k as isize) * step;
            if target_col < 0 || target_col >= len {
                // Whatever reaches the end of the window falls off its edge.
                let edge_x = if target_col < 0 { full_l } else { full_r };
                let outward = if target_col < 0 { -1.0 } else { 1.0 };
                scratch_curtain_actions.push((edge_x, base_y, outward, amt));
                if let Some(d) = diag {
                    d.curtain_mass += amt;
                }
                continue;
            }
            let idx = target_col as usize;
            let old_h = pile_heights[idx];
            let kept = amt.min((col_cap(k) - old_h).max(0.0));
            pile_heights[idx] = old_h + kept;
            if let Some(d) = diag {
                d.berm_mass += kept;
            }
            // One flake per overflowing column is tossed; what it does not carry goes to the other heap columns
            // below rather than vanishing. More flakes would land back on the heap and build it up.
            let mut overflow = amt - kept;
            if throws && overflow > 0.0 && *total_spawned < max_spawn {
                let col_x = pile_x_start + idx as f32 * 2.0 + 1.0;
                let surface_y = base_y - pile_heights[idx];
                // Thrown like the snow the brush flings: along the stroke and up at an angle.
                let bvx = if dir != 0 {
                    ((dir as f32) * speed * rng.gen_range(0.12..0.38) + rng.gen_range(-80.0..80.0))
                        .clamp(-450.0, 450.0)
                } else {
                    let s_sign = (col_x - cx).signum();
                    let s_sign = if s_sign == 0.0 { 1.0 } else { s_sign };
                    s_sign * rng.gen_range(20.0..140.0)
                };
                let bvy = (-bvx.abs() * rng.gen_range(0.5..0.9) - rng.gen_range(40.0..160.0))
                    .clamp(-700.0, 0.0);
                scratch_spawn_actions.push((col_x, surface_y, bvx, bvy, skip_owner));
                *total_spawned += 1;
                overflow -= SNOW_PER_THROWN_FLAKE;
            }
            spare += overflow.max(0.0);
            *min_c_ref = (*min_c_ref).min(idx);
            *max_c_ref = (*max_c_ref).max(idx);
        }

        // The overflow fills heap columns that still have room. Whatever is left over is returned: a slow stroke
        // packs it away on purpose (storing it would raise the heap without bound or spread it ahead and flatten
        // the snow there), a brisk one puts it back where it came from.
        for k in 0..w_cols {
            if spare <= 0.0 {
                break;
            }
            let target_col = start_c + (k as isize) * step;
            if target_col < 0 || target_col >= len {
                break;
            }
            let idx = target_col as usize;
            let add = spare.min((col_cap(k) - pile_heights[idx]).max(0.0));
            pile_heights[idx] += add;
            spare -= add;
            if let Some(d) = diag {
                d.berm_mass += add;
            }
        }
        spare.max(0.0)
    }

    pub fn fling_owner(&mut self, owner: isize, wvx: f32, wvy: f32, dt: f32) {
        let _ = dt;
        let speed = wvx.hypot(wvy);
        if speed < 700.0 {
            return;
        }

        let key = Some(owner);
        let data = match self.owner_data.get(&key) {
            Some(d) => d,
            None => return,
        };

        let intervals = &data.visible_intervals;
        if intervals.is_empty() {
            return;
        }

        self.scratch_valid_cols.clear();
        if let Some(pile) = self.piles.get(&key) {
            if pile.heights.is_empty() {
                return;
            }
            for (i, &h) in pile.heights.iter().enumerate() {
                if h > 0.3 {
                    let col_x = pile.x_start + i as f32 * 2.0 + 1.0;
                    let is_visible = intervals.iter().any(|&(v1, v2)| col_x >= v1 && col_x <= v2);
                    if is_visible {
                        self.scratch_valid_cols.push(i);
                    }
                }
            }
        } else {
            return;
        }

        if self.scratch_valid_cols.is_empty() {
            return;
        }

        let mut rng = rand::thread_rng();
        let num_centers = rng.gen_range(1..=3).min(self.scratch_valid_cols.len());
        let mut total_removed = 0.0f32;
        self.scratch_spawn_actions.clear();

        if let Some(pile) = self.piles.get_mut(&key) {
            let mut min_c = usize::MAX;
            let mut max_c = 0;
            for _ in 0..num_centers {
                if self.scratch_valid_cols.is_empty() {
                    break;
                }
                let rand_idx = rng.gen_range(0..self.scratch_valid_cols.len());
                let center_col = self.scratch_valid_cols.swap_remove(rand_idx);

                let patch_w = rng.gen_range(6..=12);
                let half_width = patch_w as f32 / 2.0;
                let start_c = (center_col as isize - half_width as isize).max(0) as usize;
                let end_c = (center_col as isize + half_width as isize)
                    .min(pile.heights.len() as isize - 1) as usize;

                for c in start_c..=end_c {
                    let h = pile.heights[c];
                    if h <= 0.0 {
                        continue;
                    }
                    let dist = (c as f32 - center_col as isize as f32).abs();
                    if dist <= half_width {
                        let f = 0.5 * (1.0 + (std::f32::consts::PI * dist / half_width).cos());
                        let reduction = h * 0.7 * f;
                        if reduction > 0.0 {
                            pile.heights[c] -= reduction;
                            total_removed += reduction;
                            min_c = min_c.min(c);
                            max_c = max_c.max(c);

                            let col_x = pile.x_start + c as f32 * 2.0 + 1.0;
                            let surface_y = pile.y - (h - reduction);
                            let bvx = -wvx * 0.35 + rng.gen_range(-80.0..80.0);
                            let bvy = -wvy * 0.35 - rng.gen_range(20.0..120.0);
                            self.scratch_spawn_actions
                                .push((col_x, surface_y, bvx, bvy, owner));
                        }
                    }
                }
            }

            // Snow came off: the pile is redrawn, whether or not evening out its slopes changes anything more.
            if min_c <= max_c {
                relax_range(
                    &mut pile.heights,
                    min_c.saturating_sub(4),
                    max_c + 4,
                    MAX_SLOPE,
                );
                pile.dirty = true;
            }
        }

        let flake_count = ((total_removed / 1.5).round() as usize).min(25);
        for _ in 0..flake_count {
            if self.scratch_spawn_actions.is_empty() {
                break;
            }
            let idx = rng.gen_range(0..self.scratch_spawn_actions.len());
            let (x, y, bvx, bvy, skip_owner) = self.scratch_spawn_actions.swap_remove(idx);
            self.spawn_thrown(x, y, bvx, bvy, skip_owner);
        }
    }

    pub fn push_flakes(&mut self, cx: f32, cy: f32, cvx: f32, cvy: f32, strength: f32) {
        let r = 80.0f32;
        for flake in &mut self.flakes {
            if flake.fade_target > 0.0 && flake.fade > 0.05 {
                let dx = flake.x - cx;
                let dy = flake.y - cy;
                let d = (dx * dx + dy * dy).sqrt();
                if d < r {
                    let w = (1.0 - d / r).powi(2) * strength;
                    flake.bvx += (cvx * 0.35 + dx / d.max(1.0) * 140.0) * w;
                    flake.bvy += (cvy * 0.35 + dy / d.max(1.0) * 140.0) * w;
                    flake.bvx = flake.bvx.clamp(-700.0, 700.0);
                    flake.bvy = flake.bvy.clamp(-700.0, 700.0);
                }
            }
        }
    }

    pub fn brush(
        &mut self,
        cx: f32,
        cy: f32,
        cvx: f32,
        cvy: f32,
        win_rects: &[(isize, tiny_skia::Rect)],
    ) {
        let speed = (cvx * cvx + cvy * cvy).sqrt();
        if let Some(ref mut d) = self.brush_diag {
            d.speed_sum += speed;
            d.speed_count += 1;
            if speed > 1.0 {
                d.cursor_moved = true;
            }
        }

        let mut rng = rand::thread_rng();
        let radius = BRUSH_RADIUS;
        // A cursor pushing snow sideways keeps plowing through its own heap, and a fast stroke in any direction
        // cuts through; only a resting or slowly sinking one can be buried.
        let pushing = cvx.abs() > 40.0 || speed > 150.0;
        self.cursor = Some((cx, cy, pushing));
        let mut total_spawned = 0;
        // Thrown flakes that can still be added before the cap on extra flakes.
        let extra_room =
            MAX_EXTRA_FLAKES.saturating_sub(self.flakes.iter().filter(|f| f.extra).count());
        self.scratch_spawn_actions.clear();

        let owners: Vec<Option<isize>> = self.piles.keys().cloned().collect();

        for owner in owners {
            let mut hidden = false;
            if is_floor_like(owner) {
                for (_, rect) in win_rects {
                    if cx >= rect.x()
                        && cx <= rect.x() + rect.width()
                        && cy >= rect.y()
                        && cy <= rect.y() + rect.height()
                    {
                        hidden = true;
                        break;
                    }
                }
            } else {
                if let Some(hwnd) = owner {
                    if let Some(pos) = win_rects.iter().position(|(h, _)| *h == hwnd) {
                        for (_, rect) in win_rects.iter().take(pos) {
                            if cx >= rect.x()
                                && cx <= rect.x() + rect.width()
                                && cy >= rect.y()
                                && cy <= rect.y() + rect.height()
                            {
                                hidden = true;
                                break;
                            }
                        }
                    }
                }
            }

            if hidden {
                continue;
            }

            if let Some(pile) = self.piles.get_mut(&owner) {
                if pile.heights.is_empty() {
                    continue;
                }
                let base = pile.y;
                let len = pile.heights.len();

                if is_floor_like(owner) {
                    // Gradual, circle-shaped erase: only the part of each snow column that overlaps
                    // the brush circle is removed, and only a fraction per call.
                    const FLOOR_ERASE_FRAC: f32 = 0.1;
                    const FLOOR_ERASE_MAX: f32 = 1.5;
                    let mut min_c = usize::MAX;
                    let mut max_c = 0;
                    let mut floor_removed = 0.0f32;

                    for i in 0..len {
                        let h = pile.heights[i];
                        if h <= 0.0 {
                            continue;
                        }
                        let col_x = pile.x_start + i as f32 * 2.0 + 1.0;
                        let dx = col_x - cx;
                        if dx.abs() >= radius {
                            continue;
                        }
                        let s = (radius * radius - dx * dx).sqrt();
                        // vertical overlap of the circle chord [cy-s, cy+s] with the snow column [base-h, base]
                        let overlap = (cy + s).min(base) - (cy - s).max(base - h);
                        if overlap <= 0.0 {
                            continue;
                        }
                        let removed = (overlap * FLOOR_ERASE_FRAC).min(FLOOR_ERASE_MAX).min(h);
                        pile.heights[i] = h - removed;
                        floor_removed += removed;
                        min_c = min_c.min(i);
                        max_c = max_c.max(i);
                    }
                    if floor_removed > 0.0 {
                        if let Some(ref mut d) = self.brush_diag {
                            d.snow_removed += floor_removed;
                        }
                        let _ = relax_range(
                            &mut pile.heights,
                            min_c.saturating_sub(4),
                            max_c + 4,
                            MAX_SLOPE,
                        );
                        pile.dirty = true;
                    }
                } else {
                    let mut total_removed = 0.0f32;
                    let mut min_c = usize::MAX;
                    let mut max_c = 0;
                    let mut touched_points: Vec<(f32, f32, f32)> = Vec::new();
                    // Snow taken off each plowed column this step, by column.
                    let mut taken: Vec<(usize, f32)> = Vec::new();

                    // The berm pushed ahead of the cursor rises only a little above the snow it is made of. The
                    // cap follows the mean depth of the whole pile, which plowing never raises; a cap from the
                    // snow near the cursor would include the berm itself and ratchet up on every brush step.
                    let mean_depth = pile.heights.iter().sum::<f32>() / len as f32;
                    let hard_cap_val = Self::hard_cap(false, owner, base);
                    let plow_cap = hard_cap_val.min((mean_depth * 1.5 + 10.0).max(18.0));

                    // The brush plows only while the cursor moves; a resting cursor just keeps the snow out of
                    // its solid core, so hovering over a drift leaves a round dent instead of digging a pit.
                    // A fast stroke bites deeper, so it has more snow to throw.
                    let plow_frac = PLOW_FRAC * (speed / 60.0).clamp(0.0, 1.0)
                        + 0.6 * ((speed - FLING_MIN_SPEED) / 900.0).clamp(0.0, 1.0);
                    // A cursor that has sunk into the drift digs nothing, and the snow closes over it.
                    let sunk = !pushing
                        && cursor_buried(&pile.heights, &pile.bed, pile.x_start, base, cx, cy);
                    if sunk {
                        // The snow closes over it gradually: each step it moves a small share of the way to how
                        // it would settle.
                        let col = |x: f32| ((x - pile.x_start) / 2.0).max(0.0) as usize;
                        let lo = col(cx - radius - 12.0).min(len - 1);
                        let hi = col(cx + radius + 12.0).min(len - 1);
                        let mut settled = pile.heights[lo..=hi].to_vec();
                        let n = settled.len();
                        if relax_range(&mut settled, 0, n - 1, MAX_SLOPE) {
                            for (h, t) in pile.heights[lo..=hi].iter_mut().zip(&settled) {
                                *h += (t - *h) * SINK_SETTLE_FRAC;
                            }
                            pile.dirty = true;
                        }
                    }
                    for i in 0..len {
                        let h = pile.heights[i];
                        if h <= 0.0 {
                            continue;
                        }
                        let col_x = pile.x_start + i as f32 * 2.0 + 1.0;
                        let dx = col_x - cx;
                        if dx.abs() >= radius {
                            continue;
                        }
                        // This column's snow starts on its bed, lower on a rounded corner.
                        let base = base + pile.drop(i);
                        let mut new_h = h;
                        let s = (radius * radius - dx * dx).sqrt();
                        // Only where the circle crosses the surface: a cursor that has sunk into a drift is
                        // covered over instead of digging a shaft up to the top.
                        if plow_frac > 0.0 && cy - s <= base && cy + s >= base - h && !sunk {
                            let arc_h = (base - (cy + s)).max(0.0);
                            if h > arc_h {
                                new_h = h - (h - arc_h) * plow_frac;
                            }
                        }
                        if dx.abs() < CURSOR_CORE {
                            let sc = (CURSOR_CORE * CURSOR_CORE - dx * dx).sqrt();
                            let limit = (base - (cy + sc)).max(0.0);
                            if cy - sc <= base && new_h > limit && !sunk {
                                new_h -= (new_h - limit) * CORE_FRAC;
                            }
                        }
                        if new_h < h {
                            pile.heights[i] = new_h;
                            total_removed += h - new_h;
                            min_c = min_c.min(i);
                            max_c = max_c.max(i);
                            touched_points.push((col_x, base - new_h, dx));
                            if dx.abs() >= CURSOR_CORE {
                                taken.push((i, h - new_h));
                            }
                        }
                    }

                    if total_removed > 0.0 {
                        // The heights changed even when the relax below finds nothing to even out (a thin
                        // layer), so the drawn shape must be rebuilt now, not when the next flake lands.
                        pile.dirty = true;
                        let speed_val = (cvx * cvx + cvy * cvy).sqrt();
                        // A mostly vertical stroke parts the snow to both sides instead of pushing it.
                        let dir = if cvx.abs() > 40.0 && cvx.abs() > cvy.abs() * 0.5 {
                            cvx.signum() as i32
                        } else {
                            0
                        };
                        // Most of what a fast stroke knocks loose flies off rather than piling up ahead.
                        let fling_frac = ((speed_val - FLING_MIN_SPEED) / 900.0).clamp(0.0, 0.95);

                        // Only as much snow flies off as there are flakes for; the rest stays in the heap
                        // instead of vanishing when the flake budget is spent.
                        let thrown_part = total_removed * fling_frac;
                        let room = MAX_THROWN_PER_STEP
                            .min(extra_room)
                            .saturating_sub(total_spawned);
                        let flake_count = if touched_points.is_empty() {
                            0
                        } else {
                            ((thrown_part / SNOW_PER_THROWN_FLAKE).round() as usize).min(room)
                        };
                        let thrown_used =
                            (flake_count as f32 * SNOW_PER_THROWN_FLAKE).min(thrown_part);
                        let skip_hwnd = owner.unwrap_or(0);
                        for _ in 0..flake_count {
                            let p_idx = rng.gen_range(0..touched_points.len());
                            let (col_x, surface_y, dx) = touched_points[p_idx];
                            // The snow flies the way the cursor flicks it: sideways on a sideways stroke, up on
                            // an upward one, with a little lift and spread.
                            // Each flake takes its own share of the cursor's speed, so the snow fans out
                            // instead of flying as one clump.
                            let side = if dx >= 0.0 { 1.0 } else { -1.0 };
                            let spread = if dir == 0 {
                                side * rng.gen_range(20.0..140.0)
                            } else {
                                rng.gen_range(-80.0..80.0)
                            };
                            // A downward hit splashes the snow out to the sides and up.
                            let (push_x, push_y) = if cvy > 0.0 {
                                let k = cvy * rng.gen_range(0.08..0.25);
                                (side * k, -k)
                            } else {
                                (0.0, cvy * rng.gen_range(0.2..0.6))
                            };
                            let bvx = (cvx * rng.gen_range(0.12..0.38) + push_x + spread)
                                .clamp(-450.0, 450.0);
                            // Snow knocked sideways rises at an angle in the direction of the throw, so it
                            // arcs away before it comes down instead of skimming along the surface.
                            let rise = bvx.abs() * rng.gen_range(0.5..0.9);
                            let bvy =
                                (push_y - rise - rng.gen_range(40.0..160.0)).clamp(-700.0, 0.0);
                            self.scratch_spawn_actions
                                .push((col_x, surface_y, bvx, bvy, skip_hwnd));
                            total_spawned += 1;
                        }

                        if let Some(ref mut d) = self.brush_diag {
                            d.snow_removed += total_removed;
                            d.thrown_spawned += flake_count;
                        }

                        let remaining_part = total_removed - thrown_used;
                        let o_data = self.owner_data.get(&owner);
                        let full_left = o_data.map_or(pile.x_start, |d| d.full_left);
                        let full_right =
                            o_data.map_or(pile.x_start + len as f32 * 2.0, |d| d.full_right);

                        // A compact heap just outside the brush, like snow gathered in front of a blade.
                        let touched_columns = touched_points.len();
                        let w_cols =
                            (touched_columns as f32 * 0.6).clamp(8.0, 16.0).round() as usize;
                        let col_of = |x: f32| ((x - pile.x_start - 1.0) / 2.0).round() as isize;

                        let mut diag_ref = self.brush_diag.take();
                        let mut leftover = 0.0f32;
                        if dir != 0 {
                            let start_c = col_of(cx + (dir as f32) * (radius + 2.0));
                            leftover += Self::distribute_berm(
                                remaining_part,
                                start_c,
                                dir as isize,
                                &mut pile.heights,
                                &mut min_c,
                                &mut max_c,
                                full_left,
                                full_right,
                                base,
                                &mut self.scratch_curtain_actions,
                                &mut self.scratch_spawn_actions,
                                &mut total_spawned,
                                MAX_THROWN_PER_STEP.min(extra_room),
                                plow_cap,
                                &mut diag_ref,
                                w_cols,
                                skip_hwnd,
                                cx,
                                speed_val,
                                dir,
                                pile.x_start,
                            );
                        } else {
                            // Both heaps start outside the brush: snow put under the cursor would be swept up again
                            // on the next step and flash in and out.
                            let half_rem = remaining_part * 0.5;
                            leftover += Self::distribute_berm(
                                half_rem,
                                col_of(cx + radius + 2.0),
                                1,
                                &mut pile.heights,
                                &mut min_c,
                                &mut max_c,
                                full_left,
                                full_right,
                                base,
                                &mut self.scratch_curtain_actions,
                                &mut self.scratch_spawn_actions,
                                &mut total_spawned,
                                MAX_THROWN_PER_STEP.min(extra_room),
                                plow_cap,
                                &mut diag_ref,
                                w_cols,
                                skip_hwnd,
                                cx,
                                speed_val,
                                dir,
                                pile.x_start,
                            );
                            leftover += Self::distribute_berm(
                                half_rem,
                                col_of(cx - radius - 2.0),
                                -1,
                                &mut pile.heights,
                                &mut min_c,
                                &mut max_c,
                                full_left,
                                full_right,
                                base,
                                &mut self.scratch_curtain_actions,
                                &mut self.scratch_spawn_actions,
                                &mut total_spawned,
                                MAX_THROWN_PER_STEP.min(extra_room),
                                plow_cap,
                                &mut diag_ref,
                                w_cols,
                                skip_hwnd,
                                cx,
                                speed_val,
                                dir,
                                pile.x_start,
                            );
                        }
                        self.brush_diag = diag_ref;

                        // A brisk stroke that found neither flakes nor heap room for some snow puts it back on
                        // the plowed columns outside the cursor's core instead of losing it, each in proportion to
                        // what it gave and never more, so the trench keeps its shape instead of growing spikes.
                        // Only the little snow from under the core itself is packed away.
                        if leftover > 0.0 && speed_val >= TOSS_MIN_SPEED {
                            let given: f32 = taken.iter().map(|&(_, t)| t).sum();
                            if given > 0.0 {
                                let back = (leftover / given).min(1.0);
                                for &(i, t) in &taken {
                                    pile.heights[i] += t * back;
                                }
                            }
                        }

                        // Rounds the crest of the heap and the rims of the trench the stroke touched, without
                        // touching the snow further away. Neither this nor the relax below moves snow across the
                        // cursor, which holds up the walls beside it; otherwise snow slides back under the cursor
                        // and flickers.
                        let disc = CursorDisc::new(
                            &pile.heights,
                            &pile.bed,
                            pile.x_start,
                            base,
                            (cx, cy, pushing),
                        );
                        let (lo, hi) = (min_c, max_c);
                        match disc.as_ref().map(CursorDisc::range) {
                            Some((b_lo, b_hi)) => {
                                if b_lo > 0 {
                                    smooth_range(&mut pile.heights, lo, b_lo - 1, 1);
                                }
                                smooth_range(&mut pile.heights, b_hi + 1, hi, 1);
                            }
                            None => smooth_range(&mut pile.heights, lo, hi, 1),
                        }
                        pile.dirty = true;
                        if min_c <= max_c {
                            relax_range_around(
                                &mut pile.heights,
                                min_c.saturating_sub(4),
                                max_c + 4,
                                2.6,
                                disc.as_ref(),
                                &pile.bed,
                            );
                        }
                    }
                }
            }
        }

        let curtain_actions = std::mem::take(&mut self.scratch_curtain_actions);
        for (edge_x, y, outward, amount) in curtain_actions {
            self.spawn_curtain(edge_x, y, outward, amount);
        }

        // Snow the cursor throws skips its own window while it flies, so it does not crash into the snow beside
        // where it was picked up; then it may land on that window again, like any other snow.
        let actions = self.scratch_spawn_actions.clone();
        for (x, y, bvx, bvy, skip_owner) in actions {
            self.spawn_brush_thrown(x, y - 3.0, bvx, bvy, skip_owner);
        }
    }

    pub fn update(&mut self, dt: f32, segments: &[Segment]) {
        // A flake removed in this update still has to be drawn away, so the update that empties the sky is not still.
        let had_flakes = !self.flakes.is_empty();
        let mut rng = rand::thread_rng();
        self.wind_time += f64::from(dt);
        let height_limit = self.height_limit;
        let strength = self.strength;

        let global_wind = global_wind(self.wind_time);
        if self.clearing || self.clear_hold {
            self.clear_gust = 1.0;
        } else if self.clear_gust > 0.0 {
            self.clear_gust = (self.clear_gust - dt / 0.8).max(0.0);
        }

        for data in self.owner_data.values_mut() {
            data.visible_intervals.clear();
        }

        self.scratch_current_owners.clear();
        for seg in segments {
            self.scratch_current_owners.insert(seg.owner);
            let data = self
                .owner_data
                .entry(seg.owner)
                .or_insert_with(|| OwnerData {
                    y: seg.y,
                    full_left: seg.full_left,
                    full_right: seg.full_right,
                    visible_intervals: Vec::new(),
                });
            data.y = seg.y;
            data.full_left = seg.full_left;
            data.full_right = seg.full_right;
            data.visible_intervals.push((seg.x1, seg.x2));
        }
        self.owner_data
            .retain(|owner, _| self.scratch_current_owners.contains(owner));

        // 1. Remove piles whose owner is no longer present
        let mut owners_to_remove = Vec::new();
        for owner in self.piles.keys() {
            if !self.scratch_current_owners.contains(owner) {
                owners_to_remove.push(*owner);
            }
        }
        for owner in owners_to_remove {
            if let Some(pile) = self.piles.remove(&owner) {
                let columns: Vec<_> = pile
                    .heights
                    .iter()
                    .enumerate()
                    .map(|(i, &h)| (pile.x_start + i as f32 * 2.0 + 1.0, pile.y, h))
                    .collect();
                Self::release_snow(&mut self.flakes, &columns, &mut rng);
            }
            self.owner_data.remove(&owner);
        }

        // 2. Update existing piles or create/resize in place
        let mut trimmed = Vec::new();
        for (owner, data) in &self.owner_data {
            let num_cols = ((data.full_right - data.full_left) / 2.0).ceil().max(1.0) as usize;
            let x_start = data.full_left;
            let y = data.y;

            if let Some(pile) = self.piles.get_mut(owner) {
                let x_changed = pile.x_start != x_start;
                let y_changed = pile.y != y;
                let size_changed = pile.heights.len() != num_cols;

                pile.x_start = x_start;
                pile.y = y;

                if size_changed {
                    let old_heights = std::mem::take(&mut pile.heights);
                    let mut new_heights = vec![0.0; num_cols];
                    for (i, &h) in old_heights.iter().enumerate() {
                        if i < num_cols {
                            new_heights[i] = h;
                        } else {
                            trimmed.push((x_start + i as f32 * 2.0 + 1.0, y, h));
                        }
                    }
                    pile.heights = new_heights;
                    if !is_floor_like(*owner) {
                        pile.bed = corner_bed(num_cols, self.corner_radius);
                        pile.corner = self.corner_radius;
                    }
                    pile.dirty = true;
                }

                if x_changed || y_changed || size_changed {
                    pile.dirty = true;
                }

                // Where another window in front now covers this one's top edge, its snow falls off: brought behind
                // another window, a window keeps no hidden snow to show again later.
                if !is_floor_like(*owner) {
                    for (i, h) in pile.heights.iter_mut().enumerate() {
                        if *h <= 0.05 {
                            continue;
                        }
                        let col_x = x_start + i as f32 * 2.0 + 1.0;
                        let shown = data
                            .visible_intervals
                            .iter()
                            .any(|&(a, b)| col_x >= a && col_x <= b);
                        if !shown {
                            trimmed.push((col_x, y, *h));
                            *h = 0.0;
                            pile.dirty = true;
                        }
                    }
                }
            } else {
                self.piles.insert(
                    *owner,
                    Pile {
                        x_start,
                        y,
                        heights: vec![0.0; num_cols],
                        dirty: true,
                        cached_intervals: Vec::new(),
                        cached_shadow_path: None,
                        cached_body_path: None,
                        cached_top_path: None,
                        cached_shader: None,
                        launch: 0.0,
                        surface_up: 0.0,
                        bed: if is_floor_like(*owner) {
                            Vec::new()
                        } else {
                            corner_bed(num_cols, self.corner_radius)
                        },
                        spill: [0.0; 2],
                        corner: self.corner_radius,
                    },
                );
            }
        }

        Self::release_snow(&mut self.flakes, &trimmed, &mut rng);

        if self.clearing {
            let dir = self.clear_dir;
            self.clear_front += dir * CLEAR_FRONT_SPEED * dt;
            let front = self.clear_front;
            let extra_count = self.flakes.iter().filter(|f| f.extra).count();
            let mut new_flakes = Vec::new();
            for pile in self.piles.values_mut() {
                let mut changed = false;
                for i in 0..pile.heights.len() {
                    let h = pile.heights[i];
                    if h <= 0.0 {
                        continue;
                    }
                    let col_x = pile.x_start + i as f32 * 2.0 + 1.0;
                    let passed = if dir > 0.0 {
                        col_x <= front
                    } else {
                        col_x >= front
                    };
                    if !passed {
                        continue;
                    }
                    pile.heights[i] = 0.0;
                    changed = true;
                    if h > 0.5 && i % 2 == 0 && (extra_count + new_flakes.len()) < MAX_EXTRA_FLAKES
                    {
                        let n = if h > 10.0 { 2 } else { 1 };
                        for _ in 0..n {
                            let depth = rng.gen_range(0.5..0.9);
                            let r = rng.gen_range(1.5..3.5);
                            new_flakes.push(Flake {
                                x: col_x,
                                y: rng.gen_range((pile.y - h)..pile.y),
                                vx: rng.gen_range(450.0..900.0) * dir,
                                vy: rng.gen_range(-30.0..-5.0),
                                bvx: 0.0,
                                bvy: 0.0,
                                r,
                                alpha: 0.3 + depth * 0.65,
                                sway_phase: rng.gen_range(0.0..std::f32::consts::TAU),
                                depth,
                                bucket_idx: Self::get_bucket_idx(r),
                                fade: 1.0,
                                fade_target: 1.0,
                                extra: true,
                                ballistic: 0.0,
                                skip_owner: 0,
                                skip_for: f32::INFINITY,
                                settle: DEFAULT_SETTLE,
                            });
                        }
                    }
                }
                if changed {
                    pile.dirty = true;
                }
            }
            self.flakes.extend(new_flakes);
            if (dir > 0.0 && self.clear_front > self.width + 200.0)
                || (dir < 0.0 && self.clear_front < -200.0)
            {
                self.clearing = false;
                self.clear_front = 0.0;
            }
        }

        if self.clear_hold && !self.clearing {
            self.clear_hold_time += dt;
            let extra_left = !self.flakes.is_empty();
            if !extra_left || self.clear_hold_time > 10.0 {
                self.clear_hold = false;
                self.refill_from_top = true;
                // Paused, a flake the gust did not get off a very wide desktop in time would stay frozen where it
                // is: let it fade out instead (fading goes on while paused).
                if self.frozen {
                    for flake in &mut self.flakes {
                        flake.fade_target = 0.0;
                    }
                }
            }
        }
        let hold = self.clear_hold;

        let clear_gust = self.clear_gust;
        // The sweep's wave as a phase in one turn, so it stays exact in `f32` however long Snowfall runs.
        let clear_phase = (self.wind_time * 6.0).rem_euclid(std::f64::consts::TAU) as f32;
        let clearing_now = self.clearing;
        let front_now = self.clear_front;
        let dir_now = self.clear_dir;

        self.scratch_remove_indices.clear();
        let alive_count = self
            .flakes
            .iter()
            .filter(|f| !f.extra && f.fade_target > 0.0)
            .count();
        for (i, flake) in self.flakes.iter_mut().enumerate() {
            if flake.fade < flake.fade_target {
                flake.fade = (flake.fade + 1.5 * dt).min(flake.fade_target);
            } else if flake.fade > flake.fade_target {
                flake.fade = (flake.fade - 1.5 * dt).max(flake.fade_target);
            }

            if flake.fade_target == 0.0 && flake.fade <= 0.01 {
                self.scratch_remove_indices.push(i);
                continue;
            }

            flake.sway_phase += dt * 2.0;
            let sway = flake.sway_phase.sin() * (5.0 + flake.depth * 10.0);
            let effective_wind = global_wind * (0.5 + 0.5 * flake.depth);
            // A flake is swept by the clearing gust once the wave front has passed it
            let passed_front = if dir_now > 0.0 {
                flake.x <= front_now
            } else {
                flake.x >= front_now
            };
            let swept = hold && (!clearing_now || passed_front);
            if self.frozen && !swept {
                // Paused: only the clearing gust moves snow.
                continue;
            }
            if swept {
                flake.bvx += CLEAR_GUST_WIND * 2.5 * dt * dir_now;
            }
            let mut swirl_x = 0.0f32;
            let mut swirl_y = 0.0f32;
            if swept && clear_gust > 0.0 {
                let dir = if flake.depth < 0.7 { 1.0 } else { -1.0 };
                let ang = flake.sway_phase * CLEAR_SWIRL_RATE * dir;
                swirl_x = ang.cos() * CLEAR_SWIRL_SPEED * clear_gust;
                swirl_y = (ang.sin() * CLEAR_SWIRL_SPEED
                    + (flake.x * 0.008 - clear_phase * dir_now).sin() * 300.0)
                    * clear_gust;
            }
            let prev_x = flake.x;
            let prev_y = flake.y;
            flake.x +=
                (flake.vx * strength + (effective_wind + sway) * strength + flake.bvx + swirl_x)
                    * dt;
            flake.skip_for -= dt;
            flake.y += (flake.vy * strength + flake.bvy + swirl_y) * dt;

            if flake.extra && flake.ballistic > 0.0 {
                flake.bvy += 520.0 * dt;
                flake.bvx *= (-dt).exp();
                flake.bvy *= (-0.8 * dt).exp();
                flake.ballistic -= dt;
                if flake.ballistic <= 0.0 {
                    flake.bvx *= (-4.0 * dt).exp();
                    flake.bvy *= (-4.0 * dt).exp();
                }
            } else {
                let fade = (-flake.settle * dt).exp();
                flake.bvx *= fade;
                flake.bvy *= fade;
            }

            let mut landed = false;
            let mut land_seg_owner = None;
            let mut side_hit = None;

            if flake.fade_target > 0.0 && !hold {
                for seg in segments {
                    if flake.skip_owner != 0
                        && flake.skip_for > 0.0
                        && seg.owner == Some(flake.skip_owner)
                    {
                        continue;
                    }
                    if flake.x >= seg.x1 && flake.x <= seg.x2 {
                        if let Some(pile) = self.piles.get(&seg.owner) {
                            let col_idx = ((flake.x - pile.x_start) / 2.0).floor() as i32;
                            if col_idx >= 0 && (col_idx as usize) < pile.heights.len() {
                                let h = pile.heights[col_idx as usize];
                                let surface_y = pile.y + pile.drop(col_idx as usize) - h;
                                // On a rounded corner the snow lies lower, so the band reaches lower too.
                                let land_limit = seg.y + 10.0 + pile.drop(col_idx as usize);
                                if is_floor_like(seg.owner) {
                                    // Where a window covers the base of this pile, the pile is not visible: the flake
                                    // falls on past it, down over the window, instead of piling up out of sight.
                                    let probe_y = pile.y - 1.0;
                                    let covered = self.window_rects.iter().any(|(_, r)| {
                                        flake.x >= r.x()
                                            && flake.x <= r.x() + r.width()
                                            && probe_y >= r.y()
                                            && probe_y <= r.y() + r.height()
                                    });
                                    if covered {
                                        continue;
                                    }
                                }
                                // Also a fast flake that crossed the landing band within one frame, as long as it
                                // was over the window when it did.
                                let in_band = flake.y <= land_limit;
                                let swept =
                                    prev_y <= land_limit && prev_x >= seg.x1 && prev_x <= seg.x2;
                                if flake.y >= surface_y && (in_band || swept) {
                                    landed = true;
                                    land_seg_owner = seg.owner;
                                    // Blown in from beside a window's end, below the snow's surface there, it hit
                                    // the side of the drift rather than landing on top of it.
                                    // The window's own edges: the last 2 px column may reach a pixel past the
                                    // right one.
                                    if !pile.bed.is_empty() && prev_y > surface_y {
                                        if prev_x < seg.full_left {
                                            side_hit = Some(0);
                                        } else if prev_x > seg.full_right {
                                            side_hit = Some(1);
                                        }
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
            }

            if landed {
                if let Some(pile) = self.piles.get_mut(&land_seg_owner) {
                    // Snow that hit the side of a drift does not pile up on its end into a wall: it joins what
                    // slides off that end.
                    if let Some(side) = side_hit {
                        pile.spill[side] += (0.5 + 0.35 * flake.r) * ACCUMULATION;
                    }
                    let col_idx = if side_hit.is_some() {
                        -1
                    } else {
                        ((flake.x - pile.x_start) / 2.0).floor() as i32
                    };
                    // On a window the cursor is a solid: snow settles under it only up to the bottom of
                    // its disc, and a flake that lands on it is gone.
                    let disc = match self.cursor {
                        Some(cursor) if !is_floor_like(land_seg_owner) => {
                            CursorDisc::new(&pile.heights, &pile.bed, pile.x_start, pile.y, cursor)
                        }
                        _ => None,
                    };
                    if col_idx >= 0 && (col_idx as usize) < pile.heights.len() {
                        let target_col = col_idx as usize;
                        let amount = (0.5 + 0.35 * flake.r) * ACCUMULATION;
                        let land_cap = Self::landing_cap(height_limit, land_seg_owner, pile.y);
                        let max_at = |i: usize| {
                            disc.as_ref()
                                .and_then(|d| d.limit(i))
                                .map_or(land_cap, |l| l.min(land_cap))
                        };
                        let len = pile.heights.len();

                        let mut touched_min = target_col;
                        let mut touched_max = target_col;

                        if target_col > 0 {
                            let c_left = target_col - 1;
                            pile.heights[c_left] = Self::add_capped(
                                pile.heights[c_left],
                                0.25 * amount,
                                max_at(c_left),
                            );
                            touched_min = touched_min.min(c_left);
                            touched_max = touched_max.max(c_left);
                        }

                        pile.heights[target_col] = Self::add_capped(
                            pile.heights[target_col],
                            0.5 * amount,
                            max_at(target_col),
                        );
                        touched_min = touched_min.min(target_col);
                        touched_max = touched_max.max(target_col);

                        if target_col + 1 < len {
                            let c_right = target_col + 1;
                            pile.heights[c_right] = Self::add_capped(
                                pile.heights[c_right],
                                0.25 * amount,
                                max_at(c_right),
                            );
                            touched_min = touched_min.min(c_right);
                            touched_max = touched_max.max(c_right);
                        }

                        let _ = relax_range_around(
                            &mut pile.heights,
                            touched_min.saturating_sub(4),
                            touched_max + 4,
                            MAX_SLOPE,
                            disc.as_ref(),
                            &pile.bed,
                        );
                        pile.dirty = true;
                    }
                }

                if flake.extra || !self.snowing {
                    self.scratch_remove_indices.push(i);
                } else if !hold && alive_count <= self.target_flake_count {
                    flake.y = -flake.r;
                    flake.x = rng.gen_range(0.0..self.width);
                    let depth = rng.gen_range(0.0..1.0);
                    flake.depth = depth;
                    flake.r = if depth < 0.5 {
                        rng.gen_range(0.8..1.5)
                    } else {
                        rng.gen_range(2.5..4.0)
                    };
                    flake.bucket_idx = Self::get_bucket_idx(flake.r);
                    flake.vy = 40.0 + depth * 100.0;
                    flake.bvx = 0.0;
                    flake.bvy = 0.0;
                    flake.alpha = 0.3 + depth * 0.65;
                    flake.fade = 0.0;
                    flake.fade_target = 1.0;
                } else {
                    flake.fade_target = 0.0;
                }
            } else if flake.x < -flake.r
                || flake.x > self.width + flake.r
                || flake.y > self.height + flake.r
            {
                if flake.extra || !self.snowing {
                    self.scratch_remove_indices.push(i);
                } else if !hold && alive_count <= self.target_flake_count {
                    flake.y = -flake.r;
                    flake.x = rng.gen_range(0.0..self.width);
                    let depth = rng.gen_range(0.0..1.0);
                    flake.depth = depth;
                    flake.r = if depth < 0.5 {
                        rng.gen_range(0.8..1.5)
                    } else {
                        rng.gen_range(2.5..4.0)
                    };
                    flake.bucket_idx = Self::get_bucket_idx(flake.r);
                    flake.vy = 40.0 + depth * 100.0;
                    flake.bvx = 0.0;
                    flake.bvy = 0.0;
                    flake.alpha = 0.3 + depth * 0.65;
                    flake.fade = 0.0;
                    flake.fade_target = 1.0;
                } else {
                    flake.fade_target = 0.0;
                }
            }
        }

        if !self.scratch_remove_indices.is_empty() {
            self.scratch_remove_indices
                .sort_unstable_by(|a, b| b.cmp(a));
            for &idx in &self.scratch_remove_indices {
                self.flakes.swap_remove(idx);
            }
        }

        // 4. Intensity decrease
        let alive_count = self
            .flakes
            .iter()
            .filter(|f| !f.extra && f.fade_target > 0.0)
            .count();
        // A stopped snowfall lets the flakes in the air land instead of fading them out.
        if self.snowing && alive_count > self.target_flake_count {
            let excess = alive_count - self.target_flake_count;
            let n = ((excess as f32 * (1.0 - (-dt / 1.5).exp())).ceil() as usize).min(alive_count);
            let mut chosen = 0;
            let mut attempts = 0;
            while chosen < n && attempts < n * 10 {
                attempts += 1;
                let idx = rng.gen_range(0..self.flakes.len());
                if !self.flakes[idx].extra && self.flakes[idx].fade_target > 0.0 {
                    self.flakes[idx].fade_target = 0.0;
                    chosen += 1;
                }
            }
        }

        // 5. Intensity increase
        let mut current_alive = self
            .flakes
            .iter()
            .filter(|f| !f.extra && f.fade_target > 0.0)
            .count();
        while !hold && self.snowing && current_alive < self.target_flake_count {
            let depth = rng.gen_range(0.0..1.0);
            let x = rng.gen_range(0.0..self.width);
            let y = if self.refill_from_top {
                rng.gen_range((-0.4 * self.height)..0.0)
            } else {
                rng.gen_range((-0.1 * self.height)..self.height)
            };
            let mut flake = Self::flake_at_depth(&mut rng, x, y, depth);
            flake.fade = 0.0;
            self.flakes.push(flake);
            current_alive += 1;
        }
        if !hold && self.snowing {
            self.refill_from_top = false;
        }
        if self.flakes.len() > 6000 {
            self.flakes.drain(0..self.flakes.len() - 6000);
        }

        self.scratch_spawn_actions.clear();
        for (owner, pile) in &mut self.piles {
            if is_floor_like(*owner) {
                continue;
            }
            let data = match self.owner_data.get(owner) {
                Some(d) => d,
                None => continue,
            };
            let full_left = data.full_left;
            let full_right = data.full_right;
            let h_cap = Self::hard_cap(height_limit, *owner, pile.y);
            let mut pile_modified = false;
            let mut min_c = usize::MAX;
            let mut max_c = 0;
            let num_cols = pile.heights.len();
            if num_cols < 2 {
                continue;
            }

            for (i, h) in pile.heights.iter_mut().enumerate() {
                if *h > h_cap {
                    *h = h_cap;
                    pile_modified = true;
                    min_c = min_c.min(i);
                    max_c = max_c.max(i);
                }
            }

            // Snow keeps flowing to the ends, down the rounded corners. The end column stands at most a slope's
            // step above the bare edge beyond it; what slides past it is collected and drops off as lumps. None of
            // this moves snow across the cursor.
            let disc = self.cursor.and_then(|cursor| {
                CursorDisc::new(&pile.heights, &pile.bed, pile.x_start, pile.y, cursor)
            });
            let ends = END_RELAX_COLS.min(num_cols - 1);
            for (lo, hi) in [(0, ends), (num_cols - 1 - ends, num_cols - 1)] {
                if relax_range_around(
                    &mut pile.heights,
                    lo,
                    hi,
                    MAX_SLOPE,
                    disc.as_ref(),
                    &pile.bed,
                ) {
                    pile.dirty = true;
                }
            }
            for (side, end) in [(0, 0), (1, num_cols - 1)] {
                let h = pile.heights[end];
                // Only a cursor down at the snow holds the end up; one anywhere above it does not.
                let held = disc
                    .as_ref()
                    .and_then(|d| d.limit(end))
                    .is_some_and(|limit| limit < h + 1.0);
                if !held && h > MAX_SLOPE + 0.01 {
                    let slid = (h - MAX_SLOPE) * 0.5;
                    pile.heights[end] -= slid;
                    pile.spill[side] += slid;
                    pile.dirty = true;
                }
                if pile.spill[side] >= SPILL_RELEASE {
                    let (edge_x, outward) = if side == 0 {
                        (full_left, -1.0)
                    } else {
                        (full_right, 1.0)
                    };
                    let surface_y = pile.y + pile.drop(end) - pile.heights[end];
                    self.scratch_curtain_actions.push((
                        edge_x,
                        surface_y,
                        outward,
                        pile.spill[side],
                    ));
                    pile.spill[side] = 0.0;
                }
            }

            // Cut down to the height limit: redrawn, whether or not evening out its slopes changes anything more.
            if pile_modified {
                relax_range_around(
                    &mut pile.heights,
                    min_c.saturating_sub(4),
                    max_c + 4,
                    MAX_SLOPE,
                    disc.as_ref(),
                    &pile.bed,
                );
                pile.dirty = true;
            }
        }

        if height_limit {
            let settle = 1.0 - (-3.0 * dt).exp();
            for (owner, pile) in &mut self.piles {
                if !is_floor_like(*owner) {
                    continue;
                }
                let cap = Self::landing_cap(true, *owner, pile.y);
                let mut changed = false;
                for h in pile.heights.iter_mut() {
                    if *h > cap {
                        let excess = *h - cap;
                        *h = if excess < 0.05 {
                            cap
                        } else {
                            *h - excess * settle
                        };
                        changed = true;
                    }
                }
                if changed {
                    pile.dirty = true;
                }
            }
        }

        let curtain_actions = std::mem::take(&mut self.scratch_curtain_actions);
        for (edge_x, y, outward, amount) in curtain_actions {
            self.spawn_curtain(edge_x, y, outward, amount);
        }

        // Nothing to show changed: no flake in the air, no pile reshaped, no sweep or hop going on.
        self.still = !had_flakes
            && self.flakes.is_empty()
            && !self.clearing
            && !self.clear_hold
            && self
                .piles
                .values()
                .all(|pile| !pile.dirty && pile.launch <= 0.0);

        for (owner, pile) in &mut self.piles {
            pile.update_cache(*owner, &self.owner_data);
        }

        self.step_hops(dt);
    }

    /// Whether the last `update` changed nothing that is drawn: the previous frame still shows the snow as it is.
    pub fn is_still(&self) -> bool {
        self.still
    }

    /// The cursor is not at the snow (it holds a dragged window): nothing is held up by it until it brushes again.
    pub fn forget_cursor(&mut self) {
        self.cursor = None;
    }

    /// Follows the overlay to a new size after the displays changed. `shift` is how far overlay-local coordinates
    /// move (the old origin minus the new one), so flakes stay where they were on screen. Piles follow their
    /// segments, which the caller rebuilds in the new coordinates.
    pub fn resize(&mut self, width: f32, height: f32, shift: (f32, f32)) {
        let (sx, sy) = shift;
        self.width = width;
        self.height = height;
        for flake in &mut self.flakes {
            flake.x += sx;
            flake.y += sy;
        }
        // Everything else that holds a position moves too, so that nothing (the brush, a fling, a pile released
        // before the next update, drawing while paused) sees the old coordinates.
        for data in self.owner_data.values_mut() {
            data.y += sy;
            data.full_left += sx;
            data.full_right += sx;
            for interval in &mut data.visible_intervals {
                interval.0 += sx;
                interval.1 += sx;
            }
        }
        for (owner, pile) in &mut self.piles {
            pile.x_start += sx;
            pile.y += sy;
            pile.dirty = true;
            pile.update_cache(*owner, &self.owner_data);
        }
        for (_, rect) in &mut self.window_rects {
            *rect = shift_rect(*rect, shift);
        }
        if self.clearing {
            self.clear_front += sx;
        }
        self.cursor = None;
    }

    /// Sets the radius of windows' rounded top corners (0 for square ones), as the display scale has it. The snow
    /// on every window lies down corners that size.
    pub fn set_corner_radius(&mut self, radius: f32) {
        if (radius - self.corner_radius).abs() < 0.01 {
            return;
        }
        self.corner_radius = radius;
        for (owner, pile) in &mut self.piles {
            if !is_floor_like(*owner) {
                pile.bed = corner_bed(pile.heights.len(), radius);
                pile.corner = radius;
                pile.dirty = true;
            }
        }
    }

    /// Tells the simulation which window is being dragged and how fast it moves up (px/s, negative when moving
    /// down), or `None` when nothing is dragged. Drives the hop of the snow on that window.
    pub fn set_dragged(&mut self, dragged: Option<(isize, f32)>) {
        self.dragged = dragged;
    }

    /// Starts or stops the snowfall. When it starts again, the new flakes come in from above the screen.
    pub fn set_snowing(&mut self, snowing: bool) {
        if snowing && !self.snowing {
            self.refill_from_top = true;
        }
        self.snowing = snowing;
    }

    /// Lets the snow on a window scatter when the window is jerked. In the window's frame the snow feels gravity
    /// plus the window's own acceleration, so a window that moves up and stops (or drops away quickly) throws its
    /// snow up: part of the pile breaks into flakes that fly up and drift back down onto the window.
    fn step_hops(&mut self, dt: f32) {
        if dt <= 0.0 {
            return;
        }
        let dt = dt.min(0.05);
        let mut launches = Vec::new();
        for (owner, pile) in &mut self.piles {
            let Some(id) = *owner else {
                continue;
            };
            if id < 0 {
                continue; // docks and grounds never move
            }
            let surface_up = match self.dragged {
                Some((dragged, up)) if dragged == id => up,
                _ => 0.0,
            };
            let surface_accel = (surface_up - pile.surface_up) / dt;
            pile.surface_up = surface_up;

            // Positive while the window decelerates harder than gravity: the snow keeps going and gains speed
            // relative to the window. Once the push ends, whatever speed was gained launches the snow.
            let rel_accel = -(HOP_GRAVITY + HOP_COUPLING * surface_accel);
            let pushed = rel_accel > 0.0;
            if pushed {
                pile.launch = (pile.launch + rel_accel * dt).min(HOP_MAX_SPEED);
            }
            // The snow leaves once the push is over, or at once if a hard stop already gave it all the speed it can
            // take, rather than a step later.
            let full = pile.launch >= HOP_MAX_SPEED;
            if (!pushed || full) && pile.launch > 0.0 {
                if pile.launch >= HOP_MIN_SPEED {
                    launches.push((id, pile.launch));
                }
                pile.launch = 0.0;
            }
        }
        for (id, speed) in launches {
            self.scatter_owner(id, speed);
        }
    }

    /// Breaks part of the snow on window `owner` into flakes thrown up at about `speed` px/s. The flakes may land on
    /// the same window again.
    fn scatter_owner(&mut self, owner: isize, speed: f32) {
        let key = Some(owner);
        let Some(intervals) = self
            .owner_data
            .get(&key)
            .map(|d| d.visible_intervals.clone())
        else {
            return;
        };
        let Some(pile) = self.piles.get_mut(&key) else {
            return;
        };
        let mut rng = rand::thread_rng();
        // A harder jerk shakes more snow loose.
        let share = (speed / HOP_MAX_SPEED).clamp(0.3, 0.8);
        let mut spawns = Vec::new();
        for (i, h) in pile.heights.iter_mut().enumerate() {
            if *h <= 0.5 {
                continue;
            }
            let col_x = pile.x_start + i as f32 * 2.0 + 1.0;
            if !intervals.iter().any(|&(a, b)| col_x >= a && col_x <= b) {
                continue;
            }
            let removed = *h * share;
            *h -= removed;
            // Roughly one flake per landing's worth of snow, at most two per column.
            let count = ((removed / ACCUMULATION).round() as usize).clamp(1, 2);
            for _ in 0..count {
                let y = pile.y - *h - rng.gen_range(0.0..removed.max(0.1));
                spawns.push((col_x, y));
            }
        }
        if spawns.is_empty() {
            return;
        }
        pile.dirty = true;

        // Spread the flake budget evenly over the whole width, so a wide window scatters along all of its edge.
        let extra = self.flakes.iter().filter(|f| f.extra).count();
        let room = MAX_EXTRA_FLAKES
            .saturating_sub(extra)
            .min(SCATTER_MAX_FLAKES);
        if spawns.len() > room {
            // A random subset keeps the flakes spread over the whole width.
            spawns.shuffle(&mut rng);
            spawns.truncate(room);
        }
        for (x, y) in spawns {
            let mut flake = Self::near_flake(&mut rng, x, y);
            flake.bvx = rng.gen_range(-60.0..60.0);
            flake.bvy = -speed * rng.gen_range(0.6..1.1);
            flake.extra = true;
            flake.settle = HOP_SETTLE;
            self.flakes.push(flake);
        }
    }

    /// Draws `pile` and returns a rectangle around every pixel it may have touched (its paths' bounds, widened for
    /// the top stroke and antialiasing), or `None` if it drew nothing.
    /// A rectangle around every pixel `pile` draws (its paths' bounds, widened for the top stroke and antialiasing),
    /// or `None` if it draws nothing.
    fn pile_bounds(pile: &Pile) -> Option<tiny_skia::Rect> {
        [
            &pile.cached_shadow_path,
            &pile.cached_body_path,
            &pile.cached_top_path,
        ]
        .into_iter()
        .flatten()
        .map(|path| path.bounds())
        .reduce(|a, b| {
            tiny_skia::Rect::from_ltrb(
                a.left().min(b.left()),
                a.top().min(b.top()),
                a.right().max(b.right()),
                a.bottom().max(b.bottom()),
            )
            .unwrap_or(a)
        })
        .and_then(|bounds| bounds.outset(3.0, 3.0))
    }

    /// Draws `pile` and returns `pile_bounds`.
    fn draw_pile(&self, pixmap: &mut PixmapMut, pile: &Pile) -> Option<tiny_skia::Rect> {
        let touched = Self::pile_bounds(pile);
        if let Some(ref shadow_path) = pile.cached_shadow_path {
            let mut paint = Paint::default();
            paint.set_color(bgra(0.0, 0.0, 0.0, 0.18));
            pixmap.fill_path(
                shadow_path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        if let Some(ref body_path) = pile.cached_body_path {
            let mut paint = Paint::default();
            if let Some(ref shader) = pile.cached_shader {
                paint.shader = shader.clone();
            } else {
                paint.set_color(bgra(1.0, 1.0, 1.0, 1.0));
            }
            pixmap.fill_path(
                body_path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        if let Some(ref top_path) = pile.cached_top_path {
            let mut paint = Paint::default();
            paint.set_color(bgra(1.0, 1.0, 1.0, 0.85));
            let stroke = Stroke {
                width: 1.5,
                ..Default::default()
            };
            pixmap.stroke_path(top_path, &paint, &stroke, Transform::identity(), None);
        }
        touched
    }

    /// Calls `area` with (left, top, right, bottom) for every part of a `width` x `height` frame `draw` may paint:
    /// each pile and each visible flake. A frame that differs from the last one only differs inside these areas,
    /// this frame's and the last one's.
    pub fn drawn_areas(&self, width: i32, height: i32, mut area: impl FnMut(f32, f32, f32, f32)) {
        for pile in self.piles.values() {
            if let Some(b) = Self::pile_bounds(pile) {
                area(b.left(), b.top(), b.right(), b.bottom());
            }
        }
        for flake in &self.flakes {
            if flake.fade <= 0.01 {
                continue;
            }
            // Every alpha step of a size has the same sprite size.
            let sprite = &self.sprites[flake.bucket_idx * 16];
            let (sw, sh) = (sprite.width as i32, sprite.height as i32);
            let px = (flake.x - sw as f32 / 2.0).round() as i32;
            let py = (flake.y - sh as f32 / 2.0).round() as i32;
            if px >= width || px + sw <= 0 || py >= height || py + sh <= 0 {
                continue;
            }
            area(px as f32, py as f32, (px + sw) as f32, (py + sh) as f32);
        }
    }

    /// Draws the frame onto `pixmap`, which must be fully transparent the piles, each window hiding the piles behind
    /// it, then the flakes.
    pub fn draw(&self, pixmap: &mut PixmapMut, win_rects: &[(isize, tiny_skia::Rect)]) {
        // Where something has been drawn so far. Everything else is still transparent, so a window only has to clear
        // what lies under it there: the piles are thin strips, so that is little, even for a maximized window.
        let mut drawn: Vec<tiny_skia::Rect> = Vec::new();
        for (owner, pile) in &self.piles {
            if is_floor_like(*owner) {
                drawn.extend(self.draw_pile(pixmap, pile));
            }
        }

        let clear_paint = Paint {
            blend_mode: tiny_skia::BlendMode::Clear,
            anti_alias: false,
            ..Default::default()
        };
        for &(hwnd, ref rect) in win_rects.iter().rev() {
            for area in &drawn {
                if let Some(under) = rect.intersect(area) {
                    pixmap.fill_rect(under, &clear_paint, Transform::identity(), None);
                }
            }

            if let Some(pile) = self.piles.get(&Some(hwnd)) {
                drawn.extend(self.draw_pile(pixmap, pile));
            }
        }

        let screen_width = pixmap.width() as i32;
        let screen_height = pixmap.height() as i32;
        let dst_data = pixmap.data_mut();

        for flake in &self.flakes {
            if flake.fade <= 0.01 {
                continue;
            }
            let effective_alpha = flake.alpha * flake.fade * self.flake_opacity;
            let alpha_idx = ((effective_alpha * 15.0).round() as usize).clamp(0, 15);
            let sprite = &self.sprites[flake.bucket_idx * 16 + alpha_idx];
            let sw = sprite.width as i32;
            let sh = sprite.height as i32;
            let px = (flake.x - sw as f32 / 2.0).round() as i32;
            let py = (flake.y - sh as f32 / 2.0).round() as i32;

            if px >= screen_width || px + sw <= 0 || py >= screen_height || py + sh <= 0 {
                continue;
            }

            let mut src_x = 0;
            let mut src_y = 0;
            let mut dst_x = px;
            let mut dst_y = py;
            let mut draw_w = sw;
            let mut draw_h = sh;

            if dst_x < 0 {
                src_x = -dst_x;
                draw_w -= src_x;
                dst_x = 0;
            }
            if dst_y < 0 {
                src_y = -dst_y;
                draw_h -= src_y;
                dst_y = 0;
            }
            if dst_x + draw_w > screen_width {
                draw_w = screen_width - dst_x;
            }
            if dst_y + draw_h > screen_height {
                draw_h = screen_height - dst_y;
            }
            if draw_w <= 0 || draw_h <= 0 {
                continue;
            }

            for y_off in 0..draw_h {
                let screen_row_idx = (dst_y + y_off) * screen_width + dst_x;
                let sprite_row_idx = (src_y + y_off) * sw + src_x;
                for x_off in 0..draw_w {
                    let si = ((sprite_row_idx + x_off) * 4) as usize;
                    let di = ((screen_row_idx + x_off) * 4) as usize;
                    let sa = sprite.data[si + 3];
                    if sa == 0 {
                        continue;
                    }
                    if sa == 255 {
                        dst_data[di] = sprite.data[si];
                        dst_data[di + 1] = sprite.data[si + 1];
                        dst_data[di + 2] = sprite.data[si + 2];
                        dst_data[di + 3] = 255;
                    } else {
                        let inv_a = 255 - sa as u32;
                        let b = sprite.data[si] as u32 + (dst_data[di] as u32 * inv_a + 127) / 255;
                        let g = sprite.data[si + 1] as u32
                            + (dst_data[di + 1] as u32 * inv_a + 127) / 255;
                        let r = sprite.data[si + 2] as u32
                            + (dst_data[di + 2] as u32 * inv_a + 127) / 255;
                        let a = sa as u32 + (dst_data[di + 3] as u32 * inv_a + 127) / 255;
                        dst_data[di] = b as u8;
                        dst_data[di + 1] = g as u8;
                        dst_data[di + 2] = r as u8;
                        dst_data[di + 3] = a as u8;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bucket_idx() {
        assert_eq!(Snow::get_bucket_idx(0.8), 0);
        assert_eq!(Snow::get_bucket_idx(4.0), 7);
        assert_eq!(Snow::get_bucket_idx(100.0), 7);
        assert_eq!(Snow::get_bucket_idx(-5.0), 0);
        for i in 0..=32 {
            let v = 0.8 + i as f32 * 0.1;
            assert!(Snow::get_bucket_idx(v) <= 7);
        }
    }

    #[test]
    fn the_wind_keeps_changing_after_days_of_running() {
        let mut s = Snow::new(1920.0, 1080.0, 0);
        let segs = [seg(None, 0.0, 1920.0, 1080.0)];
        // Past the point (2^17 s) where an `f32` clock drops a 144 Hz frame's `dt`.
        let start = 50.0 * 3600.0;
        s.wind_time = start;
        let frames = 1440;
        for _ in 0..frames {
            s.update(1.0 / 144.0, &segs);
        }
        let expected = start + f64::from(frames) * f64::from(1.0f32 / 144.0);
        assert!((s.wind_time - expected).abs() < 1e-6);
        assert!(global_wind(s.wind_time) != global_wind(start));
    }

    #[test]
    fn resizing_keeps_flakes_in_place_on_screen() {
        let mut s = Snow::new(800.0, 600.0, 10);
        let before: Vec<(f32, f32)> = s.flakes.iter().map(|f| (f.x, f.y)).collect();
        // A display added to the left and above moves the overlay origin by (-1920, -200).
        s.resize(2720.0, 800.0, (1920.0, 200.0));
        assert_eq!((s.width, s.height), (2720.0, 800.0));
        for (flake, (x, y)) in s.flakes.iter().zip(before) {
            assert_eq!((flake.x, flake.y), (x + 1920.0, y + 200.0));
        }
        s.update(0.016, &[seg(Some(1), 2000.0, 2400.0, 700.0)]);
        assert!(s.flakes.iter().all(|f| f.x.is_finite() && f.y.is_finite()));
    }

    #[test]
    fn resizing_moves_the_piles_and_the_sweep_at_once() {
        let mut s = Snow::new(800.0, 600.0, 0);
        s.update(0.016, &[seg(Some(7), 100.0, 500.0, 300.0)]);
        s.start_clear();
        let front = s.clear_front;
        s.resize(2720.0, 800.0, (1920.0, 200.0));
        // Before any update: the pile and its window's data are already in the new coordinates.
        let pile = &s.piles[&Some(7)];
        assert_eq!((pile.x_start, pile.y), (2020.0, 500.0));
        let data = &s.owner_data[&Some(7)];
        assert_eq!(
            (data.full_left, data.full_right, data.y),
            (2020.0, 2420.0, 500.0)
        );
        assert_eq!(data.visible_intervals, vec![(2020.0, 2420.0)]);
        assert_eq!(s.clear_front, front + 1920.0);
    }

    /// The Windows overlay starts 1x1 when there is no display yet, and grows once one appears.
    #[test]
    fn a_one_pixel_start_grows_to_the_screen() {
        let mut s = Snow::new(1.0, 1.0, 400);
        let tiny = [seg(None, 0.0, 1.0, 1.0)];
        for _ in 0..60 {
            s.update(1.0 / 60.0, &tiny);
        }
        s.resize(1920.0, 1080.0, (0.0, 0.0));
        let ground = [seg(None, 0.0, 1920.0, 1080.0)];
        for _ in 0..600 {
            s.update(1.0 / 60.0, &ground);
        }
        assert!(s.flakes.iter().any(|f| f.x > 100.0));
        assert!(s.flakes.iter().all(|f| f.x.is_finite() && f.y.is_finite()));
    }

    #[test]
    fn test_floor_like() {
        assert!(is_floor_like(None));
        assert!(is_floor_like(Some(GROUND_ID)));
        assert!(!is_floor_like(Some(42)));
        assert!(is_floor_like(Some(-4)));
        assert!(is_floor_like(dock_owner(2)));
    }

    #[test]
    fn test_is_ground() {
        for i in 0..4 {
            assert!(is_ground(ground_owner(i)));
            assert!(!is_ground(dock_owner(i)));
        }
        assert!(!is_ground(Some(42)));
    }

    #[test]
    fn test_new() {
        let snow_100 = Snow::new(800.0, 600.0, 100);
        assert_eq!(snow_100.flakes.len(), 100);
        for flake in &snow_100.flakes {
            assert!(flake.x >= 0.0 && flake.x <= 800.0);
            assert!(flake.y >= 0.0 && flake.y <= 600.0);
        }

        let snow_0 = Snow::new(800.0, 600.0, 0);
        assert!(snow_0.flakes.is_empty());
    }

    #[test]
    fn test_relax() {
        let mut heights = vec![0.0, 10.0, 0.0];
        let mut changed = false;
        for _ in 0..20 {
            if relax_range(&mut heights, 0, 2, 2.2) {
                changed = true;
            }
        }
        assert!(changed);
        for i in 0..heights.len() - 1 {
            let diff = (heights[i] - heights[i + 1]).abs();
            assert!(diff <= 2.2 + 0.001);
        }

        let mut smooth = vec![1.0, 1.5, 2.0];
        let orig = smooth.clone();
        let res = relax_range(&mut smooth, 0, 2, 2.2);
        assert!(!res);
        assert_eq!(smooth, orig);
    }

    fn seg(owner: Option<isize>, x1: f32, x2: f32, y: f32) -> Segment {
        Segment {
            x1,
            x2,
            y,
            owner,
            full_left: x1,
            full_right: x2,
        }
    }

    #[test]
    fn pile_created() {
        let mut s = Snow::new(800.0, 600.0, 50);
        s.update(0.0, &[seg(Some(1), 0.0, 400.0, 300.0)]);
        assert!(s.piles.contains_key(&Some(1)));
        assert_eq!(s.piles[&Some(1)].heights.len(), 200);
    }

    #[test]
    fn pile_removed() {
        let mut s = Snow::new(800.0, 600.0, 50);
        s.update(0.0, &[seg(Some(1), 0.0, 400.0, 300.0)]);
        assert!(s.piles.contains_key(&Some(1)));
        s.update(0.0, &[]);
        assert!(!s.piles.contains_key(&Some(1)));
    }

    #[test]
    fn stopped_snowfall_lets_flakes_land_and_keeps_the_snow() {
        let mut s = Snow::new(800.0, 600.0, 300);
        let segs = [seg(Some(1), 0.0, 800.0, 300.0)];
        for _ in 0..200 {
            s.update(0.05, &segs);
        }
        s.set_snowing(false);
        let in_air = s.flakes.len();
        s.update(0.05, &segs);
        // The flakes already falling are not faded out at once.
        assert!(s.flakes.len() * 2 > in_air);
        for _ in 0..600 {
            s.update(0.05, &segs);
        }
        assert!(s.flakes.is_empty(), "{} flakes left", s.flakes.len());
        let snow: f32 = s.piles[&Some(1)].heights.iter().sum();
        assert!(snow > 0.0);
        for _ in 0..100 {
            s.update(0.05, &segs);
        }
        let later: f32 = s.piles[&Some(1)].heights.iter().sum();
        assert!(
            later >= snow * 0.99,
            "landed snow went from {snow} to {later}"
        );

        s.set_snowing(true);
        s.update(0.05, &segs);
        assert_eq!(s.flakes.len(), 300);
    }

    #[test]
    fn plowing_a_thin_layer_redraws_the_pile() {
        let mut s = Snow::new(800.0, 600.0, 0);
        s.set_snowing(false);
        let segs = [seg(Some(1), 0.0, 400.0, 300.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(1)).unwrap().heights.iter_mut() {
            *h = 2.0;
        }
        s.update(0.0, &segs);
        assert!(!s.piles[&Some(1)].dirty);
        let rects = [(
            1isize,
            tiny_skia::Rect::from_xywh(0.0, 300.0, 400.0, 200.0).unwrap(),
        )];
        s.brush(200.0, 296.0, 60.0, 0.0, &rects);
        assert!(s.piles[&Some(1)].dirty);
    }

    #[test]
    fn flinging_a_thin_layer_redraws_the_pile() {
        let mut s = Snow::new(800.0, 600.0, 0);
        s.set_snowing(false);
        let segs = [seg(Some(1), 0.0, 400.0, 300.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(1)).unwrap().heights.iter_mut() {
            *h = 2.0;
        }
        s.update(0.0, &segs);
        assert!(!s.piles[&Some(1)].dirty);
        let before = s.piles[&Some(1)].heights.clone();
        // A hard sideways jerk throws snow off.
        for _ in 0..5 {
            s.fling_owner(1, 4000.0, 0.0, 0.05);
        }
        let pile = &s.piles[&Some(1)];
        assert_ne!(pile.heights, before, "the fling took no snow");
        assert!(pile.dirty);
    }

    #[test]
    fn a_fast_stroke_through_deep_snow_leaves_no_spikes() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        s.height_limit = false;
        let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = 40.0;
        }
        // The air is already full of thrown snow, so what the stroke knocks loose goes back to the trench.
        for _ in 0..MAX_EXTRA_FLAKES {
            s.spawn_brush_thrown(50.0, 50.0, 0.0, 0.0, 0);
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        let mut x = 300.0f32;
        for _ in 0..8 {
            let nx = x + 25.0;
            for k in 1..=3 {
                s.brush(x + (nx - x) * k as f32 / 3.0, 480.0, 1500.0, 0.0, &rects);
            }
            x = nx;
        }
        // The trench the stroke cut, from where it started to where the cursor is now.
        let hs = &s.piles[&Some(7)].heights;
        let (a, b) = (
            ((300.0 - 101.0) / 2.0) as usize + 8,
            ((x - 101.0) / 2.0) as usize - 8,
        );
        for i in a..b {
            let spike = hs[i] - hs[i - 1].max(hs[i + 1]);
            assert!(spike < 4.0, "a {spike} px spike at column {i}");
        }
    }

    #[test]
    fn snow_falls_off_where_another_window_covers_a_window() {
        let mut s = Snow::new(1200.0, 900.0, 0);
        let segs = [seg(Some(7), 200.0, 1000.0, 500.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = 10.0;
        }
        // Another window comes to the front over the right half of the top edge.
        let covered = [Segment {
            x1: 200.0,
            x2: 600.0,
            y: 500.0,
            owner: Some(7),
            full_left: 200.0,
            full_right: 1000.0,
        }];
        s.update(0.0, &covered);
        // (Away from the window's left edge, where the snow is trimmed anyway.)
        let hs = &s.piles[&Some(7)].heights;
        assert!(
            hs[40..190].iter().all(|&h| h > 9.0),
            "the uncovered half kept its snow"
        );
        assert!(
            hs[205..].iter().all(|&h| h == 0.0),
            "the covered half has no snow left"
        );
        let falling = s.flakes.iter().filter(|f| f.extra && f.x > 600.0).count();
        assert!(
            falling > 100,
            "only {falling} flakes fell from the covered half"
        );

        // Brought behind a window that covers it entirely, it has nothing left on top.
        let hidden = [Segment {
            x1: 200.0,
            x2: 200.0,
            ..covered[0]
        }];
        s.update(0.0, &hidden);
        assert!(s.piles[&Some(7)].heights.iter().all(|&h| h < 0.05));
    }

    #[test]
    fn no_nan() {
        let mut s = Snow::new(800.0, 600.0, 100);
        let segs = [seg(Some(1), 0.0, 400.0, 300.0)];
        for _ in 0..600 {
            s.update(0.05, &segs);
        }
        for f in &s.flakes {
            assert!(f.x.is_finite());
            assert!(f.y.is_finite());
            assert!(f.vx.is_finite());
            assert!(f.vy.is_finite());
        }
        for pile in s.piles.values() {
            for &h in &pile.heights {
                assert!(h.is_finite());
                assert!(h >= 0.0);
            }
        }
    }

    #[test]
    fn accumulation() {
        let mut s = Snow::new(800.0, 600.0, 400);
        let segs = [seg(Some(1), 0.0, 800.0, 300.0)];
        for _ in 0..1200 {
            s.update(0.05, &segs);
        }
        let max_h = s.piles[&Some(1)]
            .heights
            .iter()
            .cloned()
            .fold(0.0f32, f32::max);
        assert!(max_h > 0.0);
    }

    #[test]
    fn clearing_only_under_drawn_snow_gives_the_same_frame() {
        let mut s = Snow::new(800.0, 600.0, 200);
        let dock = dock_owner(0);
        let segs = [
            seg(dock, 0.0, 800.0, 560.0),
            seg(Some(7), 100.0, 500.0, 300.0),
            seg(Some(8), 300.0, 700.0, 200.0),
        ];
        s.update(0.016, &segs);
        for pile in s.piles.values_mut() {
            for (i, h) in pile.heights.iter_mut().enumerate() {
                *h = 4.0 + (i % 23) as f32;
            }
            pile.dirty = true;
        }
        s.update(0.016, &segs);
        // Front first: window 8 covers part of 7, and both reach down over the dock's snow.
        let rects = [
            (
                8,
                tiny_skia::Rect::from_xywh(300.0, 200.0, 400.0, 380.0).unwrap(),
            ),
            (
                7,
                tiny_skia::Rect::from_xywh(100.0, 300.0, 400.0, 280.0).unwrap(),
            ),
        ];
        let mut new = tiny_skia::Pixmap::new(800, 600).unwrap();
        s.draw(&mut new.as_mut(), &rects);

        // As it was: every window clears its whole rectangle.
        let mut old = tiny_skia::Pixmap::new(800, 600).unwrap();
        let mut pm = old.as_mut();
        for (owner, pile) in &s.piles {
            if is_floor_like(*owner) {
                s.draw_pile(&mut pm, pile);
            }
        }
        let clear = Paint {
            blend_mode: tiny_skia::BlendMode::Clear,
            anti_alias: false,
            ..Default::default()
        };
        for &(hwnd, rect) in rects.iter().rev() {
            pm.fill_rect(rect, &clear, Transform::identity(), None);
            if let Some(pile) = s.piles.get(&Some(hwnd)) {
                s.draw_pile(&mut pm, pile);
            }
        }
        // Flakes on top, the same in both.
        let mut flakes_only = Snow::new(800.0, 600.0, 0);
        std::mem::swap(&mut flakes_only.flakes, &mut s.flakes);
        flakes_only.draw(&mut pm, &[]);
        std::mem::swap(&mut flakes_only.flakes, &mut s.flakes);

        assert!(new.data().iter().any(|&b| b != 0));
        assert!(new.data() == old.data(), "the frames differ");
    }

    #[test]
    fn no_snow_piles_up_on_the_dock_behind_a_window() {
        let mut s = Snow::new(800.0, 600.0, 400);
        let dock = dock_owner(0);
        let segs = [seg(dock, 0.0, 800.0, 500.0)];
        // A window down to the dock over the left half, like a program opened while the snow falls.
        s.window_rects = vec![(
            7,
            tiny_skia::Rect::from_xywh(0.0, 0.0, 400.0, 500.0).unwrap(),
        )];
        let mut fell_past = false;
        for _ in 0..1200 {
            s.update(0.05, &segs);
            // Behind the window the snow falls on past the dock line.
            fell_past |= s.flakes.iter().any(|f| f.x < 390.0 && f.y > 520.0);
        }
        assert!(fell_past);
        let heights = &s.piles[&dock].heights;
        let behind = heights[..195].iter().cloned().fold(0.0f32, f32::max);
        let beside = heights[205..].iter().cloned().fold(0.0f32, f32::max);
        assert_eq!(behind, 0.0);
        assert!(beside > 0.0);
    }

    #[test]
    fn snow_scatters_when_a_rising_window_stops() {
        let mut s = Snow::new(800.0, 600.0, 0);
        let segs = [seg(Some(1), 0.0, 400.0, 300.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(1)).unwrap().heights.iter_mut() {
            *h = 8.0;
        }
        let before: f32 = s.piles[&Some(1)].heights.iter().sum();

        // Dragged up at a steady speed: the snow stays on the window.
        s.set_dragged(Some((1, 1200.0)));
        for _ in 0..30 {
            s.update(1.0 / 144.0, &segs);
        }
        let is_scattered = |f: &&Flake| f.extra && f.settle == HOP_SETTLE;
        assert!(!s.flakes.iter().any(|f| is_scattered(&f)));

        // The window stops: part of the pile turns into flakes thrown upward that may land on it again.
        s.set_dragged(None);
        s.update(1.0 / 144.0, &segs);
        s.update(1.0 / 144.0, &segs);
        let after: f32 = s.piles[&Some(1)].heights.iter().sum();
        assert!(after < before);
        let thrown: Vec<_> = s.flakes.iter().filter(is_scattered).collect();
        assert!(!thrown.is_empty());
        assert!(thrown.iter().all(|f| f.bvy < 0.0 && f.skip_owner == 0));
    }

    #[test]
    fn snow_hops_well_up_when_a_rising_window_stops() {
        let mut s = Snow::new(800.0, 900.0, 0);
        let segs = [seg(Some(1), 0.0, 400.0, 600.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(1)).unwrap().heights.iter_mut() {
            *h = 8.0;
        }
        s.set_dragged(Some((1, 1200.0)));
        for _ in 0..30 {
            s.update(1.0 / 144.0, &segs);
        }
        s.set_dragged(None);
        let mut highest = f32::MAX;
        for _ in 0..600 {
            s.update(1.0 / 144.0, &segs);
            for f in s.flakes.iter().filter(|f| f.extra) {
                highest = highest.min(f.y);
            }
        }
        // The pile's top is at y = 592.
        let rise = 592.0 - highest;
        assert!(rise > 120.0, "the snow hopped only {rise} px");
    }

    #[test]
    fn thrown_snow_looks_like_regular_snow() {
        let mut s = Snow::new(800.0, 600.0, 0);
        for _ in 0..50 {
            s.spawn_thrown(100.0, 100.0, 0.0, -300.0, 1);
        }
        for f in &s.flakes {
            assert!(f.depth >= 0.5);
            assert_eq!(f.vy, 40.0 + f.depth * 100.0);
            assert_eq!(f.alpha, 0.3 + f.depth * 0.65);
            assert_eq!(f.ballistic, 0.0);
            assert_eq!(f.settle, THROWN_SETTLE);
        }
    }

    #[test]
    fn released_snow_falls_along_the_whole_width() {
        let mut s = Snow::new(1600.0, 600.0, 0);
        // Fill the budget a closing window may use almost up, as busy moments do.
        let mut rng = rand::thread_rng();
        for _ in 0..MAX_EXTRA_FLAKES * 2 - 200 {
            let mut flake = Snow::near_flake(&mut rng, 10.0, 10.0);
            flake.extra = true;
            s.flakes.push(flake);
        }
        let columns: Vec<_> = (0..700)
            .map(|i| (i as f32 * 2.0 + 1.0, 300.0, 3.0))
            .collect();
        let before = s.flakes.len();
        Snow::release_snow(&mut s.flakes, &columns, &mut rand::thread_rng());
        let released: Vec<f32> = s.flakes[before..].iter().map(|f| f.x).collect();
        assert!(!released.is_empty() && released.len() <= 200);
        // Flakes come from the right half too, not only from where the budget started.
        assert!(released.iter().any(|&x| x > 1000.0));

        // A thin layer still falls.
        let thin: Vec<_> = (0..200)
            .map(|i| (i as f32 * 2.0 + 1.0, 300.0, 0.3))
            .collect();
        let mut t = Snow::new(800.0, 600.0, 0);
        Snow::release_snow(&mut t.flakes, &thin, &mut rand::thread_rng());
        assert!(!t.flakes.is_empty());
    }

    #[test]
    fn clear() {
        let mut s = Snow::new(800.0, 600.0, 100);
        s.start_clear();
        assert!(s.clearing);
        assert!(s.clear_dir == 1.0 || s.clear_dir == -1.0);

        for _ in 0..600 {
            if !s.clearing {
                break;
            }
            s.update(0.05, &[]);
        }
        assert!(!s.clearing);
    }

    #[test]
    fn a_paused_clear_leaves_no_flake_frozen_behind() {
        let mut s = Snow::new(800.0, 600.0, 100);
        for _ in 0..40 {
            s.update(0.05, &[]);
        }
        s.frozen = true;
        s.start_clear();
        // The sweep has passed, but some flakes are still on screen when the wait for them runs out.
        s.clearing = false;
        s.clear_hold_time = 9.99;
        assert!(!s.flakes.is_empty());
        for _ in 0..40 {
            s.update(0.05, &[]);
        }
        assert!(!s.is_clearing());
        // None is left on screen; the new snowfall waits above it for the pause to end.
        let left = s.flakes.iter().filter(|f| f.y >= 0.0).count();
        assert_eq!(left, 0, "{left} flakes left frozen on screen");
    }

    #[test]
    fn a_second_clear_does_not_restart_the_running_one() {
        let mut s = Snow::new(800.0, 600.0, 100);
        s.start_clear();
        for _ in 0..10 {
            s.update(0.05, &[]);
        }
        let (front, dir) = (s.clear_front, s.clear_dir);
        s.start_clear();
        assert_eq!((s.clear_front, s.clear_dir), (front, dir));
        // Once the sweep is over, a new one can start.
        while s.is_clearing() {
            s.update(0.05, &[]);
        }
        s.start_clear();
        assert!(s.is_clearing());
    }

    #[test]
    fn the_snow_is_still_once_a_stopped_snowfall_has_landed() {
        let mut s = Snow::new(800.0, 600.0, 300);
        let segs = [seg(dock_owner(0), 0.0, 800.0, 560.0)];
        for _ in 0..60 {
            s.update(0.05, &segs);
        }
        // Snowing: flakes are always in the air.
        assert!(!s.is_still());
        s.set_snowing(false);
        let mut seconds = 0.0;
        while !s.flakes.is_empty() && seconds < 60.0 {
            s.update(0.05, &segs);
            seconds += 0.05;
            // The update that takes the last flake away must still be drawn.
            if s.flakes.is_empty() {
                assert!(!s.is_still(), "the last flake's removal would not be drawn");
            }
        }
        assert!(s.flakes.is_empty(), "flakes left after a minute");
        s.update(0.05, &segs);
        assert!(s.is_still());
        // And it stays so: nothing changes by itself.
        for _ in 0..40 {
            s.update(0.05, &segs);
            assert!(s.is_still());
        }
        // Snowing again wakes it.
        s.set_snowing(true);
        for _ in 0..5 {
            s.update(0.05, &segs);
        }
        assert!(!s.is_still());
    }

    #[test]
    fn clearing_only_dirty_tiles_gives_the_same_frames() {
        let mut s = Snow::new(800.0, 600.0, 300);
        let segs = [
            seg(dock_owner(0), 0.0, 800.0, 560.0),
            seg(Some(7), 100.0, 500.0, 300.0),
        ];
        let rects = [(
            7,
            tiny_skia::Rect::from_xywh(100.0, 300.0, 400.0, 280.0).unwrap(),
        )];
        let mut whole = tiny_skia::Pixmap::new(800, 600).unwrap();
        let mut partial = tiny_skia::Pixmap::new(800, 600).unwrap();
        let mut tiles = crate::dirty::DirtyTiles::new(800, 600);
        for frame in 0..30 {
            s.update(0.05, &segs);
            whole.fill(tiny_skia::Color::TRANSPARENT);
            s.draw(&mut whole.as_mut(), &rects);

            tiles.begin_frame();
            s.drawn_areas(800, 600, |l, t, r, b| tiles.mark(l, t, r, b));
            tiles.clear(partial.data_mut());
            s.draw(&mut partial.as_mut(), &rects);
            tiles.bounds();
            assert!(whole.data() == partial.data(), "frame {frame} differs");
        }
    }

    #[test]
    fn frozen_flakes_stay_until_swept() {
        let mut s = Snow::new(800.0, 600.0, 50);
        s.frozen = true;
        let before: Vec<(f32, f32)> = s.flakes.iter().map(|f| (f.x, f.y)).collect();
        s.update(0.05, &[]);
        let after: Vec<(f32, f32)> = s.flakes.iter().map(|f| (f.x, f.y)).collect();
        assert_eq!(before, after);

        // A clear sweep still moves (and finally removes) them.
        s.start_clear();
        for _ in 0..600 {
            if !s.is_clearing() {
                break;
            }
            s.update(0.05, &[]);
        }
        assert!(!s.is_clearing());
    }

    #[test]
    fn plowed_berm_stays_near_snow_depth() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        s.height_limit = false;
        let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
        s.update(0.0, &segs);
        let depth = 30.0;
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = depth;
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        // A slow sweep through the middle of the snow used to stack a berm hundreds of pixels tall.
        let (speed, dt) = (500.0, 1.0 / 60.0);
        let mut x = 150.0f32;
        let mut peak = 0.0f32;
        while x < 1000.0 {
            let nx = x + speed * dt;
            let steps = (((nx - x) / 12.0).ceil() as i32).clamp(1, 8);
            for i in 1..=steps {
                s.brush(
                    x + (nx - x) * i as f32 / steps as f32,
                    500.0 - depth * 0.5,
                    speed,
                    0.0,
                    &rects,
                );
            }
            x = nx;
            s.update(dt, &segs);
            peak = s.piles[&Some(7)]
                .heights
                .iter()
                .cloned()
                .fold(peak, f32::max);
        }
        assert!(peak < depth * 2.0, "berm peak {peak}");
    }

    #[test]
    fn slow_plow_pushes_snow_without_throwing_it() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        s.height_limit = false;
        let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = 20.0;
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        let (speed, dt) = (200.0, 1.0 / 60.0);
        let mut x = 150.0f32;
        // A short stroke: the berm must not reach the far edge, where pushed snow is allowed to fall off.
        while x < 350.0 {
            x += speed * dt;
            s.brush(x, 490.0, speed, 0.0, &rects);
        }
        assert!(s.flakes.is_empty(), "{} flakes thrown", s.flakes.len());
    }

    #[test]
    fn plowing_keeps_the_snow_ahead_of_the_heap() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        s.height_limit = false;
        let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
        s.update(0.0, &segs);
        for (i, h) in s
            .piles
            .get_mut(&Some(7))
            .unwrap()
            .heights
            .iter_mut()
            .enumerate()
        {
            *h = if (i / 6) % 2 == 0 { 6.0 } else { 12.0 };
        }
        let before = s.piles[&Some(7)].heights.clone();
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        let mut x = 150.0f32;
        while x < 300.0 {
            x += 4.0;
            s.brush(x, 494.0, 240.0, 0.0, &rects);
        }
        // The heap ends about 60 px past the cursor; the bumps beyond it stay as they were.
        let after = &s.piles[&Some(7)].heights;
        for i in 140..after.len() {
            assert_eq!(after[i], before[i], "column {i} changed");
        }
    }

    #[test]
    fn vertical_stroke_puts_no_snow_under_the_cursor() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = 6.0;
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        let centre = 200; // x = 501
                          // Straight down onto the window's top edge (y = 500).
        for step in 0..10 {
            let prev = s.piles[&Some(7)].heights[centre - 3..=centre + 3].to_vec();
            s.brush(501.0, 470.0 + step as f32 * 3.0, 0.0, 300.0, &rects);
            let now = &s.piles[&Some(7)].heights[centre - 3..=centre + 3];
            for (a, b) in prev.iter().zip(now) {
                assert!(
                    b <= a,
                    "snow grew under the cursor at step {step}: {a} -> {b}"
                );
            }
        }
    }

    #[test]
    fn slow_plow_keeps_the_snow_while_the_heap_has_room() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        s.height_limit = false;
        let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = 4.0;
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        let before: f32 = s.piles[&Some(7)].heights.iter().sum();
        // A short stroke that the heap can hold.
        let mut x = 400.0f32;
        while x < 424.0 {
            x += 4.0;
            s.brush(x, 496.0, 240.0, 0.0, &rects);
        }
        let after: f32 = s.piles[&Some(7)].heights.iter().sum();
        assert!(
            (after - before).abs() < before * 0.001,
            "{before} -> {after}"
        );
    }

    #[test]
    fn no_snow_stays_under_a_cursor_on_the_window_edge() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = 6.0;
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        // The cursor tip sits right on the window's top edge in a thin layer, moving slowly and then resting.
        let mut x = 450.0f32;
        for step in 0..60 {
            let vx = if step < 25 { 120.0 } else { 0.0 };
            x += vx / 60.0;
            let c = ((x - 101.0) / 2.0).round() as usize;
            let prev = s.piles[&Some(7)].heights[c - 2..=c + 2].to_vec();
            s.brush(x, 500.0, vx, 0.0, &rects);
            let now = &s.piles[&Some(7)].heights[c - 2..=c + 2];
            for (a, b) in prev.iter().zip(now) {
                assert!(b <= a, "step {step}: snow under the cursor grew {a} -> {b}");
            }
        }
        // After resting, the cursor's core is clear.
        let c = ((x - 101.0) / 2.0).round() as usize;
        for &h in &s.piles[&Some(7)].heights[c - 3..=c + 3] {
            assert!(h < 0.5, "{h} left under the cursor");
        }
    }

    #[test]
    fn snow_under_a_resting_cursor_does_not_flicker() {
        let mut s = Snow::new(800.0, 600.0, 2500);
        s.height_limit = false;
        let segs = [seg(Some(7), 100.0, 700.0, 300.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = 28.0;
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 300.0, 600.0, 300.0).unwrap(),
        )];
        // The cursor rests at the surface of a drift while it keeps snowing, until the snow covers it; trims at
        // the window's edges relax the whole pile now and then.
        let (cx, cy) = (400.0, 280.0);
        let c = ((cx - 101.0) / 2.0f32).round() as usize;
        for frame in 0..600 {
            let before = s.piles[&Some(7)].heights[c - 3..=c + 8].to_vec();
            s.brush(cx, cy, 0.0, 0.0, &rects);
            s.update(1.0 / 60.0, &segs);
            if frame > 120 {
                // Snow under and beside the cursor never pops in and out: it only settles or builds up.
                let now = &s.piles[&Some(7)].heights[c - 3..=c + 8];
                for (k, (&a, &b)) in before.iter().zip(now).enumerate() {
                    assert!(
                        b > a - 1.0,
                        "frame {frame}: column {} dropped {a} -> {b}",
                        c - 3 + k
                    );
                }
            }
        }
    }

    #[test]
    fn a_cursor_sunk_into_a_drift_does_not_dig_a_shaft() {
        let mut s = Snow::new(800.0, 600.0, 0);
        s.height_limit = false;
        let segs = [seg(Some(7), 100.0, 700.0, 300.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = 40.0;
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 300.0, 600.0, 300.0).unwrap(),
        )];
        // Deep inside the drift, well below its surface.
        for _ in 0..60 {
            s.brush(400.0, 285.0, 0.0, 0.0, &rects);
            s.update(1.0 / 60.0, &segs);
        }
        let c = ((400.0 - 101.0) / 2.0f32).round() as usize;
        for &h in &s.piles[&Some(7)].heights[c - 4..=c + 4] {
            assert!(h > 39.0, "the snow over a buried cursor dropped to {h}");
        }
    }

    #[test]
    fn a_fast_flick_throws_snow_the_way_it_goes() {
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        for (vx, vy) in [
            (0.0f32, -1500.0f32),
            (1500.0, 0.0),
            (-1500.0, 0.0),
            (0.0, 1500.0),
        ] {
            let mut s = Snow::new(1600.0, 900.0, 0);
            let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
            s.update(0.0, &segs);
            for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
                *h = 20.0;
            }
            // One frame of the stroke, in 8 brush steps through the snow.
            for k in 0..8 {
                let t = k as f32 / 8.0;
                s.brush(500.0 + vx / 60.0 * t, 505.0 + vy / 60.0 * t, vx, vy, &rects);
            }
            let thrown: Vec<_> = s.flakes.iter().filter(|f| f.extra).collect();
            assert!(
                thrown.len() >= 10,
                "only {} flakes for ({vx}, {vy})",
                thrown.len()
            );
            let n = thrown.len() as f32;
            let mean_x = thrown.iter().map(|f| f.bvx).sum::<f32>() / n;
            let mean_y = thrown.iter().map(|f| f.bvy).sum::<f32>() / n;
            if vy > 0.0 {
                // A hit from above splashes the snow up and out to both sides.
                assert!(mean_y < -100.0, "a downward hit threw snow at {mean_y}");
                assert!(
                    thrown.iter().any(|f| f.bvx < -100.0) && thrown.iter().any(|f| f.bvx > 100.0)
                );
            } else if vy < 0.0 {
                assert!(mean_y < -300.0, "an upward flick threw snow at {mean_y}");
            } else {
                assert!(
                    mean_x * vx.signum() > 250.0,
                    "a sideways flick threw snow at {mean_x}"
                );
            }
        }
    }

    #[test]
    fn snow_flicked_up_lands_back_on_the_window() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        // No height limit, so the snow can grow when the flakes land back.
        s.height_limit = false;
        let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = 20.0;
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        for k in 0..8 {
            s.brush(600.0, 505.0 - 25.0 * k as f32 / 8.0, 0.0, -1500.0, &rects);
        }
        let near = |f: &Flake| f.extra && (300.0..900.0).contains(&f.x);
        let thrown = s.flakes.iter().filter(|f| near(f)).count();
        assert!(thrown >= 10);
        // The snow around the flick, right after it left.
        let mass = |s: &Snow| s.piles[&Some(7)].heights[100..400].iter().sum::<f32>();
        let after_flick = mass(&s);
        let mut lowest = 0.0f32;
        for frame in 0..300 {
            s.window_rects = rects.to_vec();
            s.update(1.0 / 60.0, &segs);
            if frame < 12 {
                // Still flying while it ignores its own window.
                assert_eq!(s.flakes.iter().filter(|f| near(f)).count(), thrown);
            }
            // Snow sliding off the window's far edges falls past them; only the flicked snow counts here.
            for f in s.flakes.iter().filter(|f| near(f)) {
                lowest = lowest.max(f.y);
            }
        }
        assert_eq!(s.flakes.iter().filter(|f| near(f)).count(), 0);
        assert!(
            lowest < 515.0,
            "thrown snow fell past the window's top edge to y = {lowest}"
        );
        // It landed back on the window: the snow there grew by about what flew off.
        let gained = mass(&s) - after_flick;
        assert!(
            gained > thrown as f32 * 0.3,
            "only {gained} snow came back from {thrown} flakes"
        );
    }

    #[test]
    fn snow_flicked_sideways_flies_off_instead_of_landing_at_once() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
        s.update(0.0, &segs);
        // A heap the cursor knocks through, with deep snow on both sides.
        for (i, h) in s
            .piles
            .get_mut(&Some(7))
            .unwrap()
            .heights
            .iter_mut()
            .enumerate()
        {
            let x = 101.0 + 2.0 * i as f32;
            *h = 20.0 + (30.0 - (x - 600.0).abs()).max(0.0);
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        for k in 0..8 {
            s.brush(560.0 + 25.0 * k as f32 / 8.0, 488.0, 1500.0, 0.0, &rects);
        }
        let thrown = s.flakes.iter().filter(|f| f.extra).count();
        assert!(thrown >= 20);
        for _ in 0..12 {
            s.update(1.0 / 60.0, &segs);
        }
        let flying = s.flakes.iter().filter(|f| f.extra && f.x > 600.0).count();
        assert!(
            flying * 2 > thrown,
            "only {flying} of {thrown} flakes flew on"
        );
    }

    #[test]
    fn a_flick_with_no_flakes_left_keeps_the_snow() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = 6.0;
        }
        // The air is already full of thrown snow.
        for _ in 0..MAX_EXTRA_FLAKES {
            s.spawn_brush_thrown(50.0, 50.0, 0.0, 0.0, 0);
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        let before: f32 = s.piles[&Some(7)].heights.iter().sum();
        for k in 0..3 {
            s.brush(500.0 + 8.0 * k as f32, 496.0, 1500.0, 0.0, &rects);
        }
        let after: f32 = s.piles[&Some(7)].heights.iter().sum();
        // Nothing can fly, so the snow is pushed aside rather than vanishing.
        assert!(
            (after - before).abs() < before * 0.001,
            "{before} -> {after}"
        );
    }

    #[test]
    fn snow_flicked_sideways_rises_at_an_angle() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = 20.0;
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        for k in 0..8 {
            s.brush(500.0 + 25.0 * k as f32 / 8.0, 488.0, 1500.0, 0.0, &rects);
        }
        let thrown: Vec<_> = s.flakes.iter().filter(|f| f.extra).collect();
        assert!(!thrown.is_empty());
        let n = thrown.len() as f32;
        let up = -thrown.iter().map(|f| f.bvy).sum::<f32>() / n;
        let along = thrown.iter().map(|f| f.bvx).sum::<f32>() / n;
        assert!(
            along > 150.0 && up > along * 0.6,
            "thrown at ({along}, -{up})"
        );
    }

    #[test]
    fn deep_snow_falls_off_a_window_that_goes_away() {
        let mut s = Snow::new(1920.0, 1080.0, 3000);
        s.height_limit = false;
        s.strength = 2.0;
        let segs = [seg(Some(7), 300.0, 1500.0, 500.0)];
        s.update(0.0, &segs);
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = 45.0;
        }
        // Heavy snowfall keeps spilling off the deep layer's edges.
        for _ in 0..600 {
            s.update(1.0 / 60.0, &segs);
        }
        let in_air = s.flakes.iter().filter(|f| f.extra).count();
        assert!(
            in_air <= MAX_EXTRA_FLAKES / 4 + 10,
            "{in_air} spilled flakes in the air"
        );
        let before = s.flakes.len();
        s.release_owner(7);
        // About one flake per 1.2 px of depth, at most two per column: 600 columns of 45 px.
        let released = s.flakes.len() - before;
        assert!(
            released >= 1100,
            "only {released} flakes fell off the window"
        );
    }

    #[test]
    fn a_fast_flick_with_no_room_anywhere_keeps_the_snow() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
        s.update(0.0, &segs);
        // A thin layer, with the columns the heap would go to already at its cap.
        for (i, h) in s
            .piles
            .get_mut(&Some(7))
            .unwrap()
            .heights
            .iter_mut()
            .enumerate()
        {
            *h = if (206..250).contains(&i) { 24.0 } else { 6.0 };
        }
        for _ in 0..MAX_EXTRA_FLAKES {
            s.spawn_brush_thrown(50.0, 50.0, 0.0, 0.0, 0);
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        let before: f32 = s.piles[&Some(7)].heights.iter().sum();
        s.brush(500.0, 496.0, 1500.0, 0.0, &rects);
        let after: f32 = s.piles[&Some(7)].heights.iter().sum();
        // At most the snow that stood under the cursor's core (8 columns of 6 px) is packed away.
        let core_snow = CURSOR_CORE * 6.0;
        assert!(
            after <= before + 0.01 && before - after <= core_snow,
            "{before} -> {after}"
        );
    }

    #[test]
    fn a_stroke_leaves_untouched_snow_beside_it_alone() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        let segs = [seg(Some(7), 100.0, 1100.0, 500.0)];
        s.update(0.0, &segs);
        // A bump at x = 475, behind a cursor at x = 501 that moves right.
        let bump = ((475.0 - 101.0) / 2.0f32).round() as usize;
        for (i, h) in s
            .piles
            .get_mut(&Some(7))
            .unwrap()
            .heights
            .iter_mut()
            .enumerate()
        {
            *h = if i == bump { 10.0 } else { 6.0 };
        }
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(100.0, 500.0, 1000.0, 400.0).unwrap(),
        )];
        s.brush(501.0, 496.0, 200.0, 0.0, &rects);
        assert_eq!(s.piles[&Some(7)].heights[bump], 10.0);
    }

    #[test]
    fn a_fast_flake_lands_only_if_it_crossed_over_the_window() {
        let mut s = Snow::new(1600.0, 900.0, 0);
        s.strength = 0.0;
        // Square corners: this is about crossing the window's edge, not about landing on a rounded corner.
        s.set_corner_radius(0.0);
        let segs = [seg(Some(7), 100.0, 1100.0, 300.0)];
        s.update(0.0, &segs);
        // In one 0.1 s step from (90, 300) to (101, 314): it reaches the window's left edge only below the
        // landing band, so it must not land.
        s.spawn_brush_thrown(90.0, 300.0, 110.0, 140.0, 0);
        s.flakes[0].ballistic = 0.0;
        s.flakes[0].settle = 0.0;
        s.update(0.1, &segs);
        assert_eq!(
            s.flakes.len(),
            1,
            "the flake landed after passing below the band"
        );
        assert_eq!(s.piles[&Some(7)].heights.iter().sum::<f32>(), 0.0);
    }

    #[test]
    fn window_snow_slides_off_its_rounded_corners_in_lumps() {
        let mut s = Snow::new(1200.0, 900.0, 2500);
        s.strength = 2.0;
        let segs = [seg(Some(7), 200.0, 1000.0, 500.0)];
        s.update(0.0, &segs);
        let mut lumps = Vec::new();
        for f in 0..1500 {
            let before = s.flakes.len();
            s.update(1.0 / 60.0, &segs);
            if f > 600 {
                lumps.extend(
                    s.flakes[before.min(s.flakes.len())..]
                        .iter()
                        .filter(|f| f.extra)
                        .map(|f| (f.x, f.bvx)),
                );
            }
        }
        // Snow keeps sliding off both ends, each lump dropping off the edge with barely a push outward.
        assert!(lumps.iter().filter(|&&(x, _)| x < 200.0).count() > 20);
        assert!(lumps.iter().filter(|&&(x, _)| x > 1000.0).count() > 20);
        assert!(lumps
            .iter()
            .all(|&(x, vx)| (x - 200.0).abs().min((x - 1000.0).abs()) < 2.0 && vx.abs() < 20.0));
        // The end column stands at most about a slope's step high (plus a flake that may have just landed on it);
        // the layer rises inward from it.
        let p = &s.piles[&Some(7)];
        let n = p.heights.len();
        for (end, inner) in [(0, 8), (n - 1, n - 9)] {
            assert!(
                p.heights[end] < MAX_SLOPE + 2.5,
                "end column {}",
                p.heights[end]
            );
            assert!(p.heights[inner] > p.heights[end] * 3.0);
        }
    }

    #[test]
    fn window_snow_lies_down_its_rounded_corners() {
        let mut s = Snow::new(1200.0, 900.0, 0);
        let segs = [seg(Some(7), 200.0, 1000.0, 500.0)];
        s.update(0.0, &segs);
        let bed = &s.piles[&Some(7)].bed;
        let n = bed.len();
        // The bed follows the window's rounded corners down at both ends and is flat between them.
        assert!(bed[0] > 2.0 && bed[n - 1] > 2.0 && bed[0] <= CORNER_RADIUS);
        assert!(bed[0] > bed[1] && bed[n / 2] == 0.0);
        for h in s.piles.get_mut(&Some(7)).unwrap().heights.iter_mut() {
            *h = 2.0;
        }
        s.piles.get_mut(&Some(7)).unwrap().dirty = true;
        s.update(0.0, &segs);
        let body = s.piles[&Some(7)]
            .cached_body_path
            .as_ref()
            .unwrap()
            .bounds();
        assert!(
            body.bottom() > 500.0 + CORNER_RADIUS - 0.5,
            "the snow does not go down the corners: {body:?}"
        );
        // Floor piles have no corners.
        assert!(s
            .piles
            .values()
            .all(|p| p.bed.is_empty() || p.bed.len() == n));
    }

    #[test]
    fn wind_does_not_build_a_wall_at_a_window_end() {
        let mut s = Snow::new(1920.0, 1080.0, 2000);
        s.height_limit = false;
        s.strength = 2.0;
        let segs = [seg(Some(7), 300.0, 1500.0, 500.0)];
        s.update(0.0, &segs);
        let mut checked = 0;
        for _ in 0..1800 {
            s.update(1.0 / 60.0, &segs);
            let wind = global_wind(s.wind_time);
            // While the wind blows hard to either side, snow blown against a drift's end must not stack up there.
            if wind.abs() > 30.0 {
                checked += 1;
                let hs = &s.piles[&Some(7)].heights;
                let n = hs.len();
                for end in [0, n - 1] {
                    assert!(
                        hs[end] < MAX_SLOPE + 2.5,
                        "a {} px wall at column {end} (wind {wind})",
                        hs[end]
                    );
                }
            }
        }
        assert!(checked > 100);
    }

    #[test]
    fn a_cursor_above_a_window_end_does_not_stop_its_snow_sliding_off() {
        let mut s = Snow::new(1920.0, 1080.0, 0);
        let segs = [seg(Some(7), 300.0, 1500.0, 500.0)];
        s.update(0.0, &segs);
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(300.0, 500.0, 1200.0, 400.0).unwrap(),
        )];
        let n = s.piles[&Some(7)].heights.len();
        for frame in 0..120 {
            // Snow keeps piling onto the right end while the cursor rests far above it.
            s.piles.get_mut(&Some(7)).unwrap().heights[n - 1] += 1.0;
            s.brush(1499.0, 200.0, 0.0, 0.0, &rects);
            s.update(1.0 / 60.0, &segs);
            if frame > 30 {
                let end = s.piles[&Some(7)].heights[n - 1];
                assert!(
                    end < MAX_SLOPE + 2.5,
                    "a {end} px wall under a cursor far above"
                );
            }
        }
    }

    #[test]
    fn the_corner_radius_follows_the_display_scale() {
        let mut s = Snow::new(1200.0, 900.0, 0);
        let segs = [seg(Some(7), 200.0, 1000.0, 500.0)];
        s.update(0.0, &segs);
        // Square corners (Windows 10): a flat bed.
        s.set_corner_radius(0.0);
        assert!(s.piles[&Some(7)].bed.iter().all(|&d| d == 0.0));
        // 150% scaling: 12 px corners, deeper than at 125%.
        s.set_corner_radius(12.0);
        let deep = s.piles[&Some(7)].bed[0];
        s.set_corner_radius(10.0);
        let shallow = s.piles[&Some(7)].bed[0];
        assert!(deep > shallow && shallow > 0.0);
        // A window that appears later gets the current radius too.
        s.set_corner_radius(12.0);
        let later = [
            seg(Some(7), 200.0, 1000.0, 500.0),
            seg(Some(8), 100.0, 300.0, 200.0),
        ];
        s.update(0.0, &later);
        assert_eq!(s.piles[&Some(8)].bed[0], deep);
    }

    #[test]
    fn a_steady_side_wind_builds_no_wall_on_an_odd_width_window() {
        // An odd width leaves the last column a pixel past the right edge.
        for t in [18.8f64, 6.2] {
            let mut s = Snow::new(1920.0, 1080.0, 2000);
            s.height_limit = false;
            s.strength = 2.0;
            let segs = [seg(Some(7), 301.0, 1502.0, 500.0)];
            s.update(0.0, &segs);
            for frame in 0..1500 {
                // Hold the wind steady, blowing hard to one side.
                s.wind_time = t;
                s.update(1.0 / 60.0, &segs);
                if frame > 600 {
                    let hs = &s.piles[&Some(7)].heights;
                    let n = hs.len();
                    for end in [0, n - 1] {
                        assert!(
                            hs[end] < MAX_SLOPE + 2.5,
                            "a {} px wall at column {end}",
                            hs[end]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_cursor_and_landings_follow_the_corner_bed() {
        let mut s = Snow::new(1200.0, 900.0, 0);
        // A deep corner, as on macOS Tahoe.
        s.set_corner_radius(26.0);
        let segs = [seg(Some(7), 200.0, 1000.0, 500.0)];
        s.update(0.0, &segs);
        let p = s.piles.get_mut(&Some(7)).unwrap();
        for h in p.heights.iter_mut() {
            *h = 2.0;
        }
        let drop0 = p.bed[0];
        assert!(drop0 > 10.0);
        let rects = [(
            7isize,
            tiny_skia::Rect::from_xywh(200.0, 500.0, 800.0, 400.0).unwrap(),
        )];
        // A resting cursor just above the corner's snow, below the window's top edge, does not touch it.
        let surface = 500.0 + drop0 - 2.0;
        s.brush(201.0, surface - CURSOR_CORE - 3.0, 0.0, 0.0, &rects);
        assert_eq!(s.piles[&Some(7)].heights[0], 2.0);
        // A slow flake reaches the snow down on the corner, below where the band ends along the flat edge, and
        // lands there. (The cursor pushed some snow off the shallower columns beside it; that is not this.)
        s.flakes.clear();
        s.spawn_brush_thrown(201.0, surface - 0.5, 0.0, 60.0, 0);
        s.flakes[0].ballistic = 0.0;
        s.strength = 0.0;
        s.update(0.016, &segs);
        assert!(
            s.flakes.is_empty(),
            "the flake fell through the snow on the corner"
        );
    }
}
