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
use tiny_skia::{Pixmap, Transform};

use crate::ui_skin::{
    self, fps_segment, inside, tile_label, tile_left, Hot, Rgb, ACC_HEADER_TOP, CLEAR_BUTTON,
    FPS_TOP, GRAB, HEADING_TEXT, MARGIN_X, MUTED_TEXT, PAUSE_BUTTON, SLIDER_TOPS, STOP_BUTTON,
    SWITCH_ROW_HEIGHT, SWITCH_TOPS, TEXT, TILES_TOP, TILE_HEIGHT, TILE_WIDTH, TRACK_WIDTH,
    UPDATE_BUTTON, UPDATE_TOP, VALUE_TEXT,
};
pub use crate::ui_skin::{CLIENT_HEIGHT, CLIENT_WIDTH};

const RELEASES_URL: &str = "https://github.com/Tomjerri1/Snowfall/releases/latest";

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
    /// The control under the mouse, and whether the button is down on it.
    hot: Hot,
    pressed: bool,
}

impl SettingsView {
    pub fn new(fonts: Fonts) -> Self {
        Self {
            fonts,
            dragging: None,
            hot: Hot::None,
            pressed: false,
        }
    }

    /// The mouse is at `pos` in the 100% layout, or outside the window (`None`). Returns whether the window should
    /// be redrawn. While a slider is dragged, it stays the one lit.
    pub fn hover(&mut self, pos: Option<(i32, i32)>) -> bool {
        let hot = match (self.dragging, pos) {
            (Some((slider, _)), _) => Hot::Slider(slider as usize),
            (None, Some((x, y))) => ui_skin::hot_at(x, y),
            (None, None) => Hot::None,
        };
        let changed = hot != self.hot;
        self.hot = hot;
        changed
    }

    /// Whether the tiles' snowfall is running, so the window should be redrawn about 15 times a second.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub fn animating(state: &AppState) -> bool {
        state.acc_windows.load(Ordering::Relaxed)
            || state.acc_dock.load(Ordering::Relaxed)
            || state.acc_ground.load(Ordering::Relaxed)
    }

    /// The window with a title bar on top, for a window that draws under its system title bar (macOS): a band
    /// `title` points tall, `width` points wide, at `points` pixels per point, then the content at `scale`.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn render_with_title(
        &self,
        state: &AppState,
        actions: &Actions,
        (scale, points): (f32, f32),
        (width, title): (f32, f32),
        time: f32,
    ) -> Option<Pixmap> {
        let content = self.render(state, actions, scale, time)?;
        let band = (title * points).round() as u32;
        let mut pixmap = Pixmap::new(content.width(), band + content.height())?;
        ui_skin::paint_title(
            &mut pixmap,
            Transform::from_scale(points, points),
            (width, title),
            None,
        );
        pixmap.draw_pixmap(
            0,
            band as i32,
            content.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        // The title, centred as macOS sets it.
        let mut c = Canvas {
            pixmap: &mut pixmap,
            scale: points,
        };
        c.text(
            self.fonts.regular.as_ref(),
            "Snowfall Settings",
            13.0,
            (0xC8, 0xD6, 0xE8),
            Align::Center,
            (0, 0, width.round() as i32, title.round() as i32),
        );
        Some(pixmap)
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
        let transform = Transform::from_scale(scale, scale);
        let look = ui_skin::look(state, (actions.autostart)(), self.hot, self.pressed);
        ui_skin::paint(&mut pixmap, transform, &look, false);
        for (i, kind) in [TileKind::Windows, TileKind::Dock, TileKind::Ground]
            .into_iter()
            .enumerate()
        {
            if let Some(icon) = icon_pixmap(kind, look.tiles[i], scale, time) {
                ui_skin::tile_icon(&mut pixmap, transform, i, &icon);
            }
        }

        let mut c = Canvas {
            pixmap: &mut pixmap,
            scale,
        };
        let regular = self.fonts.regular.as_ref();
        let bold = self.fonts.bold.as_ref().or(regular);

        // Sliders.
        let flakes = state.target_flakes.load(Ordering::Relaxed);
        let values = [
            ((flakes as f32 - 50.0) * 100.0 / 2950.0).round() as usize,
            state.opacity.load(Ordering::Relaxed),
            state.strength.load(Ordering::Relaxed),
        ];
        for ((title, value), top) in ["Intensity", "Opacity", "Strength"]
            .into_iter()
            .zip(values)
            .zip(SLIDER_TOPS)
        {
            c.text(
                regular,
                title,
                15.0,
                TEXT,
                Align::Left,
                (MARGIN_X, top + 5, MARGIN_X + 150, top + 25),
            );
            c.text(
                regular,
                &format!("{value}%"),
                15.0,
                VALUE_TEXT,
                Align::Right,
                (MARGIN_X + 150, top + 5, MARGIN_X + TRACK_WIDTH, top + 25),
            );
        }

        // Accumulate tiles.
        c.text(
            bold,
            ui_skin::HEADING,
            14.0,
            HEADING_TEXT,
            Align::Left,
            (
                MARGIN_X,
                ACC_HEADER_TOP,
                MARGIN_X + TRACK_WIDTH,
                ACC_HEADER_TOP + 20,
            ),
        );
        for (i, title) in ["Windows", "Dock", "Ground"].into_iter().enumerate() {
            c.text(
                regular,
                title,
                15.0,
                ui_skin::tile_text(&look, i),
                Align::Center,
                tile_label(i),
            );
        }

        // Switches.
        for (title, top) in ["Height limit", "Mouse pushes snow", "Autostart"]
            .into_iter()
            .zip(SWITCH_TOPS)
        {
            c.text(
                regular,
                title,
                15.0,
                TEXT,
                Align::Left,
                (MARGIN_X, top, MARGIN_X + 220, top + SWITCH_ROW_HEIGHT),
            );
        }

        // Frame rate.
        c.text(
            regular,
            "Frame rate",
            15.0,
            TEXT,
            Align::Left,
            (MARGIN_X, FPS_TOP, 118, FPS_TOP + ui_skin::CONTROL_HEIGHT),
        );
        for (i, fps) in FPS_CHOICES.into_iter().enumerate() {
            let label = if fps == FPS_AUTO {
                "Auto".to_string()
            } else {
                fps.to_string()
            };
            c.text(
                regular,
                &label,
                15.0,
                ui_skin::fps_text(&look, i),
                Align::Center,
                fps_segment(i),
            );
        }

        // Pause / Stop / Clear.
        let paused = state.paused.load(Ordering::Relaxed);
        let stopped = state.snowfall_stopped.load(Ordering::Relaxed);
        for (i, (label, b)) in [
            (if paused { "Resume" } else { "Pause" }, PAUSE_BUTTON),
            (if stopped { "Start" } else { "Stop" }, STOP_BUTTON),
            ("Clear", CLEAR_BUTTON),
        ]
        .into_iter()
        .enumerate()
        {
            c.text(
                regular,
                label,
                15.0,
                ui_skin::button_text(&look, i),
                Align::Center,
                b,
            );
        }

        // Version and updates.
        let version = format!("Snowfall v{}", env!("CARGO_PKG_VERSION"));
        c.text(
            regular,
            &version,
            13.0,
            MUTED_TEXT,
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
            MUTED_TEXT,
            Align::Left,
            (MARGIN_X, UPDATE_TOP + 18, 170, UPDATE_TOP + 34),
        );
        let label = match update_state {
            update::STATE_AVAILABLE => "Update now",
            update::STATE_DOWNLOADING => "Downloading...",
            update::STATE_UPDATE_FAILED => "Open download page",
            _ => "Check for updates",
        };
        c.text(
            regular,
            label,
            15.0,
            ui_skin::button_text(&look, 3),
            Align::Center,
            UPDATE_BUTTON,
        );

        Some(pixmap)
    }

    /// The left button went down at (`x`, `y`) in the 100% layout. Returns whether anything changed.
    pub fn press(&mut self, state: &Arc<AppState>, actions: &Actions, x: i32, y: i32) -> bool {
        self.pressed = true;
        self.hot = ui_skin::hot_at(x, y);
        {
            let slider = ui_skin::slider_at(x, y)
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
        self.pressed = false;
    }
}

fn update_tag(state: &AppState) -> String {
    state
        .update_tag
        .lock()
        .map(|tag| tag.clone())
        .unwrap_or_default()
}

/// Where the thumb of `slider` is drawn, in the 100% layout.
fn thumb_x(state: &AppState, slider: Slider) -> i32 {
    let ratio = ui_skin::slider_ratio(state, slider as usize);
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
    {
        let row = ui_skin::switch_at(x, y);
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
    for (i, fps) in FPS_CHOICES.into_iter().enumerate() {
        if inside(fps_segment(i), x, y) {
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
                    (CLIENT_HEIGHT as f32 * scale).round() as u32
                )
            );
            // Opaque everywhere, and the controls are drawn over the dark background: the snowball thumbs are
            // near white.
            let pixels = pixmap.data().as_chunks::<4>().0;
            assert!(pixels.iter().all(|px| px[3] == 255));
            assert!(pixels.iter().any(|px| px[..3].iter().all(|&c| c > 240)));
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
            (FPS_TOP..FPS_TOP + ui_skin::CONTROL_HEIGHT)
                .flat_map(|y| (20..118).map(move |x| (x, y)))
                .filter(|&(x, y)| pixmap.pixel(x as u32, y as u32).unwrap().red() > 150)
                .count()
        };
        assert_eq!(lit(&without), 0);
        assert!(lit(&with) > 30);
    }

    #[test]
    fn a_title_bar_is_drawn_above_the_content() {
        let view = SettingsView::new(Fonts::load());
        let state = AppState::new();
        // macOS: 2 pixels per point, a 28 point title bar.
        let content = view.render(&state, &actions(), 2.0, 0.0).unwrap();
        let titled = view
            .render_with_title(&state, &actions(), (2.0, 2.0), (340.0, 28.0), 0.0)
            .unwrap();
        assert_eq!(titled.width(), content.width());
        assert_eq!(titled.height(), content.height() + 56);
        // The content sits below the band, unchanged.
        let row = |p: &Pixmap, y: u32| {
            p.data()[(y * p.width() * 4) as usize..][..(p.width() * 4) as usize].to_vec()
        };
        assert_eq!(row(&titled, 56 + 40), row(&content, 40));
        assert!(titled.pixels().iter().all(|px| px.alpha() == 255));
        if std::env::var_os("SNOWFALL_PREVIEW").is_some() {
            titled.save_png("macos-preview.png").unwrap();
        }
    }

    #[test]
    fn the_mouse_lights_what_it_is_over() {
        let state = Arc::new(AppState::new());
        let mut view = SettingsView::new(Fonts {
            regular: None,
            bold: None,
        });
        assert!(view.hover(Some((tile_left(1) + 10, TILES_TOP + 10))));
        assert_eq!(view.hot, Hot::Tile(1));
        assert!(!view.hover(Some((tile_left(1) + 20, TILES_TOP + 20))));
        // A dragged slider stays lit wherever the mouse goes.
        view.press(&state, &actions(), MARGIN_X, SLIDER_TOPS[0] + 35);
        view.hover(Some((5, 600)));
        assert_eq!(view.hot, Hot::Slider(0));
        view.release();
        assert!(view.hover(None));
        assert_eq!(view.hot, Hot::None);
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
        // The label is only text; the switch itself turns it on or off.
        assert!(!view.press(&state, &actions, MARGIN_X + 10, SWITCH_TOPS[2] + 17));
        assert!(view.press(
            &state,
            &actions,
            MARGIN_X + TRACK_WIDTH - 10,
            SWITCH_TOPS[2] + 17
        ));
        assert_ne!(AUTOSTART.load(Ordering::Relaxed), before);
        let (l, t, ..) = fps_segment(2);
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
