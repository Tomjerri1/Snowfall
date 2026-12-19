//! Main entry point for snowfall application.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod dirty;
mod geometry;
mod snow;
// The settings window of Linux and macOS; Windows has its own, drawn with GDI. Tests run it everywhere.
#[cfg(any(unix, test))]
mod settings_view;
mod sys;
mod tile_icons;
mod ui_skin;
mod update;

use geometry::{Accumulate, Monitor, Segment, WindowInfo};
use snow::{bgra, Snow};
use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use sys::{Backend, PlatformBackend, ScreenBounds};

/// The least time a dragged window must stay put to count as stopped; a window whose position updates less often
/// must stay put 1.2 times its usual gap between updates.
const DRAG_STOP_AFTER: Duration = Duration::from_millis(12);
/// Cursor speed (px/s) below which the cursor dragging a window counts as resting.
const DRAG_CURSOR_STILL: f32 = 30.0;
/// How long the cursor must rest before the dragged window counts as stopping: a mouse reports its position less
/// often than a fast display draws (125 Hz against 144), so a single unchanged reading is no stop.
const DRAG_CURSOR_REST: Duration = Duration::from_millis(20);
/// Time constant (s) with which a stopped window's tracked speed drops to zero.
const DRAG_STOP_FADE: f32 = 0.004;
/// How often the display refresh rate is re-read in the "Auto" frame-rate mode.
const REFRESH_RATE_RECHECK: Duration = Duration::from_secs(2);
/// While nothing moves (paused, or stopped with all the snow landed, and the cursor and windows still), frames are
/// not drawn; the loop only looks this often for something that does move, so it resumes without a visible delay.
const IDLE_POLL: Duration = Duration::from_millis(33);
/// A still frame is drawn again this often anyway: the overlay keeps snow off the settings window, which may move.
const IDLE_REDRAW: Duration = Duration::from_millis(250);

/// Builds the landing segments and shifts them into overlay-local coordinates.
fn build_local_segments(
    windows: &[WindowInfo],
    monitors: &[Monitor],
    bounds: ScreenBounds,
    acc: Accumulate,
) -> Vec<Segment> {
    let (origin_x, origin_y, _, _) = bounds;
    geometry::build_segments(windows, monitors, origin_y, acc)
        .into_iter()
        .map(|seg| Segment {
            owner: seg.owner,
            x1: seg.x1 - origin_x as f32,
            x2: seg.x2 - origin_x as f32,
            y: seg.y - origin_y as f32,
            full_left: seg.full_left - origin_x as f32,
            full_right: seg.full_right - origin_x as f32,
        })
        .collect()
}

/// The simulation's size for an overlay covering `bounds`.
fn snow_size(bounds: ScreenBounds) -> (f32, f32) {
    let (width, height) = (bounds.2 - bounds.0, bounds.3 - bounds.1);
    let w = if width > 0 { width as f32 } else { 1920.0 };
    let h = if height > 0 { height as f32 } else { 1080.0 };
    (w, h)
}

fn main() {
    let debug_mode = std::env::args().any(|arg| arg == "--debug");
    let dump_mode = std::env::args().any(|arg| arg == "--dump");
    let brushlog_mode = std::env::args().any(|arg| arg == "--brushlog");

    // A second copy (started again by hand, or by autostart next to a running one) would draw its own snow over the
    // first one's and add a second tray icon, so it quits. `--dump` only reports and may run alongside.
    // Started after an in-place update, the old copy may still be shutting down past the helper's wait: give it
    // time to let go of the lock rather than quit and leave no Snowfall running.
    let wait_for_lock = if std::env::var_os(update::RELAUNCHED_ENV).is_some() {
        Duration::from_secs(30)
    } else {
        Duration::ZERO
    };
    // Meant for this start only: programs Snowfall starts later (curl, tar, the browser, a system installer) must
    // not inherit it, nor a Snowfall one of them starts, which would then wait for the lock instead of quitting.
    // Still the only thread, so changing the environment is safe.
    std::env::remove_var(update::RELAUNCHED_ENV);
    let _instance = if dump_mode {
        None
    } else {
        let started = Instant::now();
        loop {
            match config::claim_instance() {
                Some(lock) => break Some(lock),
                None if started.elapsed() < wait_for_lock => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                None => {
                    eprintln!("snowfall: already running");
                    return;
                }
            }
        }
    };

    let state = std::sync::Arc::new(app::AppState::new());
    config::load(&state);
    // Linux and macOS: open the settings window right away, also without a tray.
    #[cfg(unix)]
    if std::env::args().any(|arg| arg == "--settings") {
        state.settings_toggle.store(true, Ordering::Relaxed);
    }
    let mut backend = PlatformBackend::start(state.clone());

    if dump_mode {
        std::thread::sleep(Duration::from_secs(5));
        let dump_str = backend.dump_windows();
        print!("{}", dump_str);
        if let Err(e) = std::fs::write("dump.txt", &dump_str) {
            eprintln!("Failed to write dump.txt: {}", e);
        }
        return;
    }

    let mut bounds = backend.bounds();
    let (mut origin_x, mut origin_y) = (bounds.0, bounds.1);
    let (w, h) = snow_size(bounds);

    let mut snow = Snow::new(w, h, 400);

    let safety_interval = Duration::from_secs(1);

    let mut last_time = Instant::now();
    let mut last_snapshot_time = Instant::now() - safety_interval;
    let mut last_window_change_time = Instant::now() - Duration::from_secs(10);

    let mut cached_windows = backend.snapshot();
    let acc_windows = state.acc_windows.load(Ordering::Relaxed);
    let acc_dock = state.acc_dock.load(Ordering::Relaxed);
    let acc_ground = state.acc_ground.load(Ordering::Relaxed);
    let mut prev_acc_windows = acc_windows;
    let mut prev_acc_dock = acc_dock;
    let mut prev_acc_ground = acc_ground;
    let mut cached_segments = build_local_segments(
        &cached_windows,
        &backend.monitors(),
        bounds,
        Accumulate {
            windows: acc_windows,
            dock: acc_dock,
            ground: acc_ground,
        },
    );

    snow.set_corner_radius(backend.corner_radius());
    snow.update(0.0, &cached_segments);
    snow.seed_initial_piles();

    let mut brushlog_last_print = Instant::now();
    if brushlog_mode {
        snow.enable_brushlog(true);
    }

    let perf_mode = std::env::args().any(|arg| arg == "--perf");
    let mut perf_frame_count = 0;
    let mut perf_frame_time_sum = 0.0;
    let mut perf_frame_time_max = 0.0f32;
    let mut perf_tracker_sum = 0.0;
    let mut perf_update_sum = 0.0;
    let mut perf_draw_sum = 0.0;
    let mut perf_present_sum = 0.0;
    let mut perf_flakes_sum = 0;
    let mut perf_last_print = Instant::now();

    struct DragSample {
        time: Instant,
        x: f32,
        y: f32,
    }
    let mut drag_samples: VecDeque<DragSample> = VecDeque::with_capacity(8);

    let mut prev_cursor_pos: Option<(f32, f32)> = None;
    // Since when the cursor has been resting, while it is.
    let mut cursor_rest_since: Option<Instant> = None;
    let mut smoothed_vel: (f32, f32) = (0.0, 0.0);
    let mut last_all_refresh = Instant::now();
    let mut was_dragging = false;

    let mut win_rects: Vec<(isize, tiny_skia::Rect)> = Vec::new();
    // The previous frame's, to tell whether the windows moved.
    let mut previous_rects: Vec<(isize, tiny_skia::Rect)> = Vec::new();
    let mut refresh_hz = backend.refresh_rate();
    let mut refresh_checked = Instant::now();
    let mut bounds_checked = Instant::now();

    let mut last_saved_snapshot = config::snapshot(&state);
    // When a frame was last drawn and presented, and whether the previous loop was a paused one.
    let mut last_drawn = Instant::now();
    // The tiles each frame changes: only those are cleared and sent.
    let mut dirty = dirty::DirtyTiles::new(bounds.2 - bounds.0, bounds.3 - bounds.1);
    let mut was_paused = false;
    let mut last_settings_check = Instant::now();

    loop {
        let frame_start = Instant::now();
        if last_settings_check.elapsed() >= Duration::from_secs(1) {
            last_settings_check = Instant::now();
            let snap = config::snapshot(&state);
            if snap != last_saved_snapshot {
                config::save(&state);
                last_saved_snapshot = snap;
            }
        }

        let opacity = state.opacity.load(Ordering::Relaxed);
        snow.flake_opacity = opacity as f32 / 100.0;

        if state.quit.load(Ordering::Relaxed) {
            break;
        }

        if !backend.pump_events() {
            state.quit.store(true, Ordering::Relaxed);
            break;
        }

        // The displays may be added, removed or rearranged at any time, also while paused or hidden: the overlay
        // then covers the new virtual screen.
        if bounds_checked.elapsed() >= REFRESH_RATE_RECHECK {
            bounds_checked = Instant::now();
            if backend.update_bounds() {
                let new_bounds = backend.bounds();
                let (w, h) = snow_size(new_bounds);
                let shift = (
                    (bounds.0 - new_bounds.0) as f32,
                    (bounds.1 - new_bounds.1) as f32,
                );
                snow.resize(w, h, shift);
                dirty = dirty::DirtyTiles::new(
                    new_bounds.2 - new_bounds.0,
                    new_bounds.3 - new_bounds.1,
                );
                for (_, rect) in &mut win_rects {
                    *rect = snow::shift_rect(*rect, shift);
                }
                bounds = new_bounds;
                (origin_x, origin_y) = (bounds.0, bounds.1);
                prev_cursor_pos = None;
                // Rebuild the windows and segments in the new coordinates on the next frame.
                last_snapshot_time = Instant::now() - safety_interval;
            }
        }

        if state.clear_requested.swap(false, Ordering::Relaxed) {
            snow.start_clear();
        }

        let moving_hwnd = backend.moving_window().unwrap_or(0);
        let is_dragging = moving_hwnd != 0;
        backend.set_high_priority(is_dragging);

        if !is_dragging && backend.fullscreen_active() {
            backend.set_overlay_visible(false);
            // Shown again, the overlay starts from a whole frame.
            dirty.mark_everything();
            std::thread::sleep(Duration::from_millis(150));
            last_time = Instant::now();
            prev_cursor_pos = None;
            continue;
        }
        backend.set_overlay_visible(true);

        // "Clear snow" still runs while paused: the simulation keeps going until the sweep is over.
        if state.paused.load(Ordering::Relaxed) && !snow.is_clearing() {
            // A paused frame does not change: it is drawn when the pause starts and now and then after that.
            if last_drawn.elapsed() >= IDLE_REDRAW || !was_paused {
                let mut pixmap = backend.pixmap_mut();
                pixmap.data_mut().fill(0);
                snow.draw(&mut pixmap, &win_rects);
                backend.present();
                last_drawn = Instant::now();
                // Drawn whole, outside the tiles' bookkeeping: the next frame starts from scratch.
                dirty.mark_everything();
            }
            was_paused = true;
            std::thread::sleep(IDLE_POLL);
            last_time = Instant::now();
            prev_cursor_pos = None;
            continue;
        }
        was_paused = false;

        for hwnd in backend.take_minimized() {
            snow.release_owner(hwnd);
            cached_windows.retain(|w| w.hwnd != hwnd);
        }

        let now = Instant::now();
        let elapsed = now.duration_since(last_time);
        let dt = elapsed.as_secs_f32();
        last_time = now;

        let (pt_x, pt_y) = backend.cursor_pos();
        let cx = pt_x as f32 - origin_x as f32;
        let cy = pt_y as f32 - origin_y as f32;
        let cursor_moved = prev_cursor_pos != Some((cx, cy));

        let mut cvx = 0.0;
        let mut cvy = 0.0;
        if let Some(prev_pos) = prev_cursor_pos {
            if dt > 0.0 {
                cvx = (cx - prev_pos.0) / dt;
                cvy = (cy - prev_pos.1) / dt;
            }
        }

        snow.target_flake_count = state.target_flakes.load(Ordering::Relaxed);
        snow.set_snowing(!state.snowfall_stopped.load(Ordering::Relaxed));
        snow.height_limit = state.height_limit.load(Ordering::Relaxed);
        snow.strength = state.strength.load(Ordering::Relaxed) as f32 / 100.0;

        let acc_windows = state.acc_windows.load(Ordering::Relaxed);
        let acc_dock = state.acc_dock.load(Ordering::Relaxed);
        let acc_ground = state.acc_ground.load(Ordering::Relaxed);

        let flags_changed = acc_windows != prev_acc_windows
            || acc_dock != prev_acc_dock
            || acc_ground != prev_acc_ground;
        if flags_changed {
            prev_acc_windows = acc_windows;
            prev_acc_dock = acc_dock;
            prev_acc_ground = acc_ground;
        }

        let mut segments_rebuilt = false;
        let tracker_timer = if perf_mode {
            Some(Instant::now())
        } else {
            None
        };

        if is_dragging {
            // Grabbing a window raises it: take the windows' order afresh as the drag starts, or a window raised
            // over another would count as covered by it, and the snow on its now visible columns would fall.
            if !was_dragging {
                cached_windows = backend.snapshot();
                last_snapshot_time = Instant::now();
            }
            if let Some(new_rect) = backend.read_rect(moving_hwnd) {
                let cur_x = new_rect.left as f32;
                let cur_y = new_rect.top as f32;
                let sample_now = Instant::now();

                let mut rect_changed = true;
                if let Some(latest) = drag_samples.back() {
                    if latest.x == cur_x && latest.y == cur_y {
                        rect_changed = false;
                    }
                }

                if !rect_changed {
                    // Once the window has not moved for longer than its own position updates take, it has
                    // stopped: its speed drops away within a frame or two, so snow on a window that stops
                    // rising hops at once instead of a fifth of a second later.
                    // How often this window's position usually updates while dragged: a slow app may move it
                    // only every few frames, which must not look like a stop.
                    let mut gaps: Vec<Duration> = drag_samples
                        .iter()
                        .zip(drag_samples.iter().skip(1))
                        .map(|(a, b)| b.time.duration_since(a.time))
                        .collect();
                    gaps.sort_unstable();
                    let usual = gaps.get(gaps.len() / 2).copied().unwrap_or(Duration::ZERO);
                    let stop_after = DRAG_STOP_AFTER.max(usual.mul_f32(1.2));
                    let still = drag_samples
                        .back()
                        .map_or(Duration::ZERO, |s| sample_now.duration_since(s.time));
                    if still >= stop_after {
                        let fade = (-dt / DRAG_STOP_FADE).exp();
                        smoothed_vel.0 *= fade;
                        smoothed_vel.1 *= fade;
                    }
                } else {
                    if drag_samples.len() >= 8 {
                        drag_samples.pop_front();
                    }
                    drag_samples.push_back(DragSample {
                        time: sample_now,
                        x: cur_x,
                        y: cur_y,
                    });

                    if drag_samples.len() >= 2 {
                        let newest = drag_samples.back().unwrap();
                        let mut chosen_oldest = drag_samples.front().unwrap();
                        for sample in &drag_samples {
                            let span = newest.time.duration_since(sample.time);
                            if span >= Duration::from_millis(16) {
                                chosen_oldest = sample;
                                if span <= Duration::from_millis(60) {
                                    break;
                                }
                            }
                        }
                        let dt_span = newest.time.duration_since(chosen_oldest.time).as_secs_f32();
                        if dt_span >= 0.016 {
                            let raw_vx = (newest.x - chosen_oldest.x) / dt_span;
                            let raw_vy = (newest.y - chosen_oldest.y) / dt_span;
                            let alpha = 1.0 - (-dt.min(0.1) / 0.05).exp();
                            smoothed_vel.0 = smoothed_vel.0 * (1.0 - alpha) + raw_vx * alpha;
                            smoothed_vel.1 = smoothed_vel.1 * (1.0 - alpha) + raw_vy * alpha;
                        }
                    }
                }

                // The cursor leads the window it drags by about a frame and is read without delay, so once it
                // rests the window is stopping too: its speed drops away now rather than a frame or two later.
                let resting = prev_cursor_pos.is_some() && cvx.hypot(cvy) < DRAG_CURSOR_STILL;
                if !resting {
                    cursor_rest_since = None;
                } else if cursor_rest_since.is_none() {
                    cursor_rest_since = Some(now);
                }
                let cursor_still = cursor_rest_since
                    .is_some_and(|since| now.duration_since(since) >= DRAG_CURSOR_REST);
                if cursor_still {
                    let fade = (-dt / DRAG_STOP_FADE).exp();
                    smoothed_vel.0 *= fade;
                    smoothed_vel.1 *= fade;
                }

                if let Some(win) = cached_windows.iter_mut().find(|w| w.hwnd == moving_hwnd) {
                    win.rect = new_rect;
                } else {
                    cached_windows.push(WindowInfo {
                        hwnd: moving_hwnd,
                        rect: new_rect,
                    });
                }
                segments_rebuilt = true;
            }

            snow.fling_owner(moving_hwnd, smoothed_vel.0, smoothed_vel.1, dt);
            // Screen y grows downward, the hop wants the upward speed.
            snow.set_dragged(Some((moving_hwnd, -smoothed_vel.1)));

            was_dragging = true;

            if last_all_refresh.elapsed() >= Duration::from_millis(100) {
                last_all_refresh = Instant::now();
                backend.refresh_rects(&mut cached_windows);
            }
        } else {
            drag_samples.clear();
            snow.set_dragged(None);

            if was_dragging {
                was_dragging = false;
                smoothed_vel = (0.0, 0.0);
                cursor_rest_since = None;
            }

            let dirty = backend.is_dirty();
            let time_since_last_snapshot = last_snapshot_time.elapsed();
            let safety_refresh = time_since_last_snapshot >= safety_interval;

            if dirty || safety_refresh {
                backend.reset_dirty();
                last_snapshot_time = Instant::now();
                cached_windows = backend.snapshot();
                segments_rebuilt = true;
                last_window_change_time = Instant::now();
            } else {
                let rects_changed = backend.refresh_rects(&mut cached_windows);
                if rects_changed {
                    last_window_change_time = Instant::now();
                    segments_rebuilt = true;
                }
            }
            last_all_refresh = Instant::now();
        }

        let tracker_duration = tracker_timer.map_or(0.0, |t| t.elapsed().as_secs_f32());

        // The snow on a dragged window is drawn where the window is now, with no lead: the overlay and the window
        // reach the screen in the same frame. Measured on Windows (Desktop Duplication captures) and on Linux (window
        // position at each present while dragging); a 25 ms lead made the snow run about 20 ms ahead at steady speed
        // and trail behind on turns and stops.
        // Whether the windows changed in a way that shows: re-reading them (every second, or after any window event)
        // often finds them just as they were.
        let mut scene_changed = false;
        if segments_rebuilt || flags_changed || is_dragging {
            let segments = build_local_segments(
                &cached_windows,
                &backend.monitors(),
                bounds,
                Accumulate {
                    windows: acc_windows,
                    dock: acc_dock,
                    ground: acc_ground,
                },
            );
            scene_changed = segments != cached_segments;
            cached_segments = segments;
        }

        std::mem::swap(&mut win_rects, &mut previous_rects);
        win_rects.clear();
        win_rects.extend(cached_windows.iter().filter_map(|win| {
            let rx = win.rect.left - origin_x;
            let ry = win.rect.top - origin_y;
            let rw = win.rect.right - win.rect.left;
            let rh = win.rect.bottom - win.rect.top;
            tiny_skia::Rect::from_xywh(rx as f32, ry as f32, rw as f32, rh as f32)
                .map(|rect| (win.hwnd, rect))
        }));
        scene_changed |= win_rects != previous_rects;

        let (steps, start_x, start_y) = if let Some(prev_pos) = prev_cursor_pos {
            let dx = cx - prev_pos.0;
            let dy = cy - prev_pos.1;
            let dist = (dx * dx + dy * dy).sqrt();
            let s = ((dist / 12.0).ceil() as i32).clamp(1, 8);
            (s, prev_pos.0, prev_pos.1)
        } else {
            (1, cx, cy)
        };

        let speed = (cvx * cvx + cvy * cvy).sqrt();
        let mouse_flakes_enabled = state.mouse_flakes.load(Ordering::Relaxed);

        if let Some(ref mut d) = snow.brush_diag {
            d.last_steps = steps as usize;
            if let Some(prev_pos) = prev_cursor_pos {
                if (cx - prev_pos.0).abs() > 0.1 || (cy - prev_pos.1).abs() > 0.1 {
                    d.cursor_moved = true;
                }
            } else {
                d.cursor_moved = true;
            }
        }

        // While a window is dragged the cursor holds it by its title bar, trailing the window a little; it must
        // not plow the snow on top as if it were swept along the edge.
        if is_dragging {
            snow.forget_cursor();
        }
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let bx = start_x + (cx - start_x) * t;
            let by = start_y + (cy - start_y) * t;
            if !is_dragging {
                snow.brush(bx, by, cvx, cvy, &win_rects);
            }
            if mouse_flakes_enabled && speed >= 20.0 {
                snow.push_flakes(bx, by, cvx, cvy, 1.0 / steps as f32);
            }
        }

        prev_cursor_pos = Some((cx, cy));

        if brushlog_mode && brushlog_last_print.elapsed() >= Duration::from_millis(500) {
            if let Some(ref d) = snow.brush_diag {
                if d.cursor_moved {
                    let avg_speed = if d.speed_count > 0 {
                        d.speed_sum / d.speed_count as f32
                    } else {
                        0.0
                    };
                    let extra_count = snow.flakes.iter().filter(|f| f.extra).count();
                    let pile_h = snow.max_pile_height_under_cursor(cx, cy, &win_rects);
                    println!(
                        "BRUSH: speed={:.1}, steps={}, removed={:.1}, berm={:.1}, curtain={:.1}, thrown={}, extra={}, pile_h={:.1}",
                        avg_speed, d.last_steps, d.snow_removed, d.berm_mass, d.curtain_mass, d.thrown_spawned, extra_count, pile_h
                    );
                }
            }
            snow.reset_brush_diag();
            brushlog_last_print = Instant::now();
        }

        let update_timer = if perf_mode {
            Some(Instant::now())
        } else {
            None
        };
        snow.window_rects.clear();
        snow.window_rects.extend_from_slice(&win_rects);
        snow.frozen = state.paused.load(Ordering::Relaxed);
        snow.update(dt.min(0.1), &cached_segments);
        let update_duration = update_timer.map_or(0.0, |t| t.elapsed().as_secs_f32());

        // Nothing moves: the frame on screen is still right, so it is neither drawn nor presented (now and then it is,
        // see `IDLE_REDRAW`). Any movement draws the next frame at once.
        let idle = snow.is_still()
            && !is_dragging
            && !scene_changed
            && !flags_changed
            && !cursor_moved
            && !debug_mode;
        let skip_frame = idle && last_drawn.elapsed() < IDLE_REDRAW;
        let mut draw_duration = 0.0;
        let mut present_duration = 0.0;
        if !skip_frame {
            last_drawn = Instant::now();
            let mut pixmap = backend.pixmap_mut();
            // Clear only where this frame draws or the last one drew; the rest is still transparent.
            dirty.begin_frame();
            if debug_mode {
                dirty.mark_everything();
            }
            let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
            snow.drawn_areas(pw, ph, |l, t, r, b| dirty.mark(l, t, r, b));
            dirty.clear(pixmap.data_mut());

            let draw_timer = if perf_mode {
                Some(Instant::now())
            } else {
                None
            };
            snow.draw(&mut pixmap, &win_rects);
            draw_duration = draw_timer.map_or(0.0, |t| t.elapsed().as_secs_f32());

            if debug_mode {
                for win in &cached_windows {
                    let rx = win.rect.left - origin_x;
                    let ry = win.rect.top - origin_y;
                    let rw = win.rect.right - win.rect.left;
                    let rh = win.rect.bottom - win.rect.top;

                    if let Some(rect) =
                        tiny_skia::Rect::from_xywh(rx as f32, ry as f32, rw as f32, rh as f32)
                    {
                        let mut pb = tiny_skia::PathBuilder::new();
                        pb.push_rect(rect);
                        if let Some(path) = pb.finish() {
                            let mut paint = tiny_skia::Paint::default();
                            let color = bgra(1.0, 0.0, 0.0, 1.0);
                            paint.set_color(color);
                            let stroke = tiny_skia::Stroke {
                                width: 2.0,
                                ..Default::default()
                            };
                            pixmap.stroke_path(
                                &path,
                                &paint,
                                &stroke,
                                tiny_skia::Transform::identity(),
                                None,
                            );
                        }
                    }
                }

                for seg in &cached_segments {
                    let mut pb = tiny_skia::PathBuilder::new();
                    pb.move_to(seg.x1, seg.y);
                    pb.line_to(seg.x2, seg.y);
                    if let Some(path) = pb.finish() {
                        let mut paint = tiny_skia::Paint::default();
                        paint.set_color(bgra(0.0, 1.0, 0.0, 1.0));
                        let stroke = tiny_skia::Stroke {
                            width: 3.0,
                            ..Default::default()
                        };
                        pixmap.stroke_path(
                            &path,
                            &paint,
                            &stroke,
                            tiny_skia::Transform::identity(),
                            None,
                        );
                    }
                }
            }

            let present_timer = if perf_mode {
                Some(Instant::now())
            } else {
                None
            };
            // What the screen shows is uncertain after a failed update: send the next frame whole.
            if !backend.present_region(dirty.bounds()) {
                dirty.mark_everything();
            }
            present_duration = present_timer.map_or(0.0, |t| t.elapsed().as_secs_f32());
        }

        let frame_duration = frame_start.elapsed().as_secs_f32();

        if perf_mode {
            perf_frame_count += 1;
            perf_frame_time_sum += frame_duration;
            if frame_duration > perf_frame_time_max {
                perf_frame_time_max = frame_duration;
            }
            perf_tracker_sum += tracker_duration;
            perf_update_sum += update_duration;
            perf_draw_sum += draw_duration;
            perf_present_sum += present_duration;
            perf_flakes_sum += snow.flakes.len();

            if perf_last_print.elapsed() >= Duration::from_secs(1) {
                let count = perf_frame_count.max(1) as f32;
                let fps = perf_frame_count as f32 / perf_last_print.elapsed().as_secs_f32();
                let avg_frame = perf_frame_time_sum / count;
                let max_frame = perf_frame_time_max;
                let avg_tracker = perf_tracker_sum / count;
                let avg_update = perf_update_sum / count;
                let avg_draw = perf_draw_sum / count;
                let avg_present = perf_present_sum / count;
                let avg_flakes = perf_flakes_sum / perf_frame_count.max(1) as usize;

                println!(
                    "PERF: fps={:.1}, flakes={}, frame_avg={:.2}ms, frame_max={:.2}ms, tracker={:.2}ms, update={:.2}ms, draw={:.2}ms, present={:.2}ms",
                    fps, avg_flakes, avg_frame * 1000.0, max_frame * 1000.0, avg_tracker * 1000.0, avg_update * 1000.0, avg_draw * 1000.0, avg_present * 1000.0
                );

                perf_frame_count = 0;
                perf_frame_time_sum = 0.0;
                perf_frame_time_max = 0.0;
                perf_tracker_sum = 0.0;
                perf_update_sum = 0.0;
                perf_draw_sum = 0.0;
                perf_present_sum = 0.0;
                perf_flakes_sum = 0;
                perf_last_print = Instant::now();
            }
        }

        let target_fps = state.target_fps.load(Ordering::Relaxed);
        let follow_display = target_fps == app::FPS_AUTO;
        if refresh_checked.elapsed() >= REFRESH_RATE_RECHECK {
            if follow_display {
                refresh_hz = backend.refresh_rate();
            }
            // The display scale, and with it the windows' corner radius, may change while running.
            snow.set_corner_radius(backend.corner_radius());
            refresh_checked = Instant::now();
        }

        if idle {
            std::thread::sleep(IDLE_POLL);
        } else if is_dragging || follow_display {
            // One frame per display refresh. A manual frame rate still renders drags smoothly, capped at 144 fps.
            let synced = backend.wait_vsync();
            // Without a vsync wait the refresh rate may be only a guess (60 where the backend cannot tell): a drag
            // is still let up to 144 fps, as in a manual frame rate.
            let max_fps = match (follow_display, synced || !is_dragging) {
                (true, true) => refresh_hz,
                (true, false) => refresh_hz.max(144),
                (false, _) => 144,
            };
            let min_frame_duration = Duration::from_secs_f64(1.0 / max_fps.max(1) as f64);
            let frame_time = now.elapsed();
            // After a successful vsync wait in "Auto" the frame is already paced; sleeping more would skip refreshes.
            let paced = synced && follow_display;
            if !paced && frame_time < min_frame_duration {
                std::thread::sleep(min_frame_duration - frame_time);
            }
        } else {
            let boost = last_window_change_time.elapsed() < Duration::from_millis(500);
            let effective_fps = if boost { 60 } else { target_fps };
            let target_frame_duration = Duration::from_secs_f64(1.0 / effective_fps as f64);
            let min_frame_duration = Duration::from_secs_f64(1.0 / 60.0);

            if boost {
                let synced = backend.wait_vsync();
                // Measured after the wait, which blocks until the refresh: the frame may already be long enough.
                let frame_time = now.elapsed();
                let limit = if synced {
                    min_frame_duration
                } else {
                    target_frame_duration
                };
                // Right after a refresh at 60 Hz the frame is a hair short of 1/60 s. Sleeping that hair rounds up to
                // a whole millisecond and misses the next refresh, so a frame that close to the limit is not held back.
                let slack = if synced {
                    Duration::from_millis(2)
                } else {
                    Duration::ZERO
                };
                if frame_time + slack < limit {
                    std::thread::sleep(limit - frame_time);
                }
            } else {
                let frame_time = now.elapsed();
                if frame_time < target_frame_duration {
                    std::thread::sleep(target_frame_duration - frame_time);
                }
            }
        }
    }

    config::save(&state);
    state.quit.store(true, Ordering::Relaxed);
    // Dropping `backend` tears down the overlay and the tray UI.
}
