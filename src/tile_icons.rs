//! The icons of the settings window's Accumulate tiles (Windows, Dock, Ground), shared by every platform's settings
//! window. They show where the snow lies, and on a tile that is on, snow falls on them.

/// What a surface tile shows.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TileKind {
    Windows,
    Dock,
    Ground,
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
pub fn animation_time() -> f32 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    // Wrapped so the f32 keeps its precision however long Snowfall runs.
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs_f32()
        % 3600.0
}

/// The icon of a surface tile at `scale` (DPI / 96), opaque, `ICON_WIDTH` x `ICON_HEIGHT` scaled and rounded up. It
/// shows where the snow lies: on a window's top edge, on the taskbar, or along the bottom of the screen. `time`
/// (seconds) moves the falling flakes of a tile that is on; a tile that is off shows them still.
pub fn icon_pixmap(kind: TileKind, on: bool, scale: f32, time: f32) -> Option<tiny_skia::Pixmap> {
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

    Some(pixmap)
}
