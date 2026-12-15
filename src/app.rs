//! Shared application state: settings and commands exchanged between the render loop and the UI.

use std::sync::atomic::{AtomicBool, AtomicUsize};

/// `target_fps` value meaning "one frame per display refresh".
pub const FPS_AUTO: usize = 0;
/// Frame-rate choices offered in the settings, `FPS_AUTO` last.
pub const FPS_CHOICES: [usize; 4] = [20, 30, 60, FPS_AUTO];

pub struct AppState {
    pub paused: AtomicBool,
    /// No new snow falls; the snow that has landed stays.
    pub snowfall_stopped: AtomicBool,
    pub target_flakes: AtomicUsize,
    /// Frames per second, or `FPS_AUTO` to follow the display refresh rate.
    pub target_fps: AtomicUsize,
    pub clear_requested: AtomicBool,
    /// Set by the Linux and macOS tray to open or close the settings window, which the frame loop's thread owns.
    #[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
    pub settings_toggle: AtomicBool,
    pub quit: AtomicBool,
    pub opacity: AtomicUsize,
    pub strength: AtomicUsize,
    pub height_limit: AtomicBool,
    pub acc_windows: AtomicBool,
    pub acc_dock: AtomicBool,
    pub acc_ground: AtomicBool,
    pub mouse_flakes: AtomicBool,
    pub update_state: AtomicUsize,
    pub update_tag: std::sync::Mutex<String>,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            paused: AtomicBool::new(false),
            snowfall_stopped: AtomicBool::new(false),
            target_flakes: AtomicUsize::new(400),
            target_fps: AtomicUsize::new(FPS_AUTO),
            clear_requested: AtomicBool::new(false),
            settings_toggle: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            opacity: AtomicUsize::new(100),
            strength: AtomicUsize::new(100),
            height_limit: AtomicBool::new(true),
            acc_windows: AtomicBool::new(true),
            acc_dock: AtomicBool::new(true),
            acc_ground: AtomicBool::new(false),
            mouse_flakes: AtomicBool::new(true),
            update_state: AtomicUsize::new(0),
            update_tag: std::sync::Mutex::new(String::new()),
        }
    }
}
