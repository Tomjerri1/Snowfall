//! Platform layer. Everything OS-specific lives behind the [`Backend`] trait; the rest of the app is platform-independent.
//!
//! A backend owns the overlay surface, the tray/settings UI, window tracking and a few system services.
//! Exactly one backend is compiled in; it is exported as [`PlatformBackend`].

use crate::app::AppState;
use crate::geometry::{Monitor, WinRect, WindowInfo};
use std::sync::Arc;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::{http_get, WindowsBackend as PlatformBackend};

#[cfg(unix)]
mod tray_shared;

#[cfg(unix)]
mod curl_http;
#[cfg(unix)]
pub use curl_http::http_get;

#[cfg(unix)]
mod unix_update;

#[cfg(any(unix, test))]
mod unix_autostart;

/// A system tool to run. On macOS it is named by its fixed path, so a program of the same name earlier in `PATH`
/// is never run in its place; on Linux the tools' places differ between distributions (NixOS has no `/usr/bin`),
/// so `PATH` finds them.
#[cfg(unix)]
pub fn system_tool(name: &'static str) -> &'static str {
    #[cfg(target_os = "macos")]
    {
        match name {
            "cp" => "/bin/cp",
            "curl" => "/usr/bin/curl",
            "open" => "/usr/bin/open",
            "tar" => "/usr/bin/tar",
            "uname" => "/usr/bin/uname",
            _ => name,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        name
    }
}

/// The AppImage file this process runs from, if it runs from one (Linux).
///
/// The AppImage runtime names its file in `APPIMAGE` and its mount in `APPDIR`, but every program started from an
/// AppImage inherits both, so `APPIMAGE` alone does not say Snowfall is that image: started from a terminal or
/// launcher that is itself an AppImage, Snowfall would take that program's file for its own, and an update or the
/// autostart entry would replace or name the wrong file. So the image counts only if this executable lies inside
/// `APPDIR` and the file is an AppImage.
#[cfg(unix)]
pub fn running_appimage() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    appimage_of(
        &exe,
        std::env::var_os("APPIMAGE").as_deref(),
        std::env::var_os("APPDIR").as_deref(),
    )
}

/// `image` if it is the AppImage `exe` runs from: `exe` is inside the image's mount `appdir`, and `image` is an
/// AppImage file.
#[cfg(any(unix, test))]
fn appimage_of(
    exe: &std::path::Path,
    image: Option<&std::ffi::OsStr>,
    appdir: Option<&std::ffi::OsStr>,
) -> Option<std::path::PathBuf> {
    let image = std::path::PathBuf::from(image.filter(|s| !s.is_empty())?);
    let appdir = std::path::Path::new(appdir.filter(|s| !s.is_empty())?);
    // The executable's path has its links resolved; resolve the mount's too, in case it lies under a linked folder.
    let appdir = appdir
        .canonicalize()
        .unwrap_or_else(|_| appdir.to_path_buf());
    (exe.starts_with(&appdir) && is_appimage_file(&image)).then_some(image)
}

/// Whether `path` is an AppImage: an ELF file with the AppImage magic `AI` and its type (1 or 2) at offset 8.
#[cfg(any(unix, test))]
fn is_appimage_file(path: &std::path::Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 11];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut head))
        .is_ok()
        && head[..4] == *b"\x7fELF"
        && head[8..10] == *b"AI"
        && matches!(head[10], 1 | 2)
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn the_macos_tools_are_where_they_are_named() {
    for name in ["cp", "curl", "open", "tar", "uname"] {
        let path = system_tool(name);
        assert!(path.starts_with('/'), "{name}");
        assert!(std::path::Path::new(path).is_file(), "{path}");
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod x11;
#[cfg(all(unix, not(target_os = "macos")))]
pub use x11::X11Backend as PlatformBackend;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::MacBackend as PlatformBackend;

#[cfg(not(any(windows, unix)))]
compile_error!("Snowfall has no platform backend for this OS yet");

/// Opaque id of a top-level window. Positive values are real windows, negative ones are reserved for synthetic owners (see `snow::GROUND_ID`).
pub type WindowId = isize;

/// Refresh rate assumed when the platform cannot report one.
pub const DEFAULT_REFRESH_RATE: u32 = 60;

/// Virtual screen as (left, top, right, bottom) in pixels.
pub type ScreenBounds = (i32, i32, i32, i32);

pub trait Backend: Sized {
    /// Initialises the platform (DPI awareness, timers, window hooks), creates the overlay and starts the tray UI.
    fn start(state: Arc<AppState>) -> Self;

    // ---- Overlay surface ----

    /// Virtual screen covered by the overlay.
    fn bounds(&self) -> ScreenBounds;
    /// Follows a change of the virtual screen (a display added, removed, rearranged or set to another resolution):
    /// resizes and moves the overlay to cover it. Returns whether `bounds` changed; the new pixels start transparent.
    fn update_bounds(&mut self) -> bool;
    /// All monitors, primary first.
    fn monitors(&self) -> Vec<Monitor>;
    /// Pixels of the overlay as premultiplied BGRA, `bounds()` wide and high.
    fn pixmap_mut(&mut self) -> tiny_skia::PixmapMut<'_>;
    /// Shows the current pixmap on screen.
    fn present(&mut self);
    /// Shows the pixels after a frame that changed only inside `area` (left, top, right, bottom, overlay pixels),
    /// or nothing (`None`). Backends that can send part of a frame send only that; the others send it whole.
    /// Returns `false` if what is on screen may now differ from the pixels (the update failed or was not shown), so
    /// the next frame should be sent whole.
    fn present_region(&mut self, area: Option<(i32, i32, i32, i32)>) -> bool {
        if area.is_some() {
            self.present();
        }
        true
    }
    /// Handles pending OS events. Returns `false` when the app should quit.
    fn pump_events(&mut self) -> bool;
    fn set_overlay_visible(&mut self, visible: bool);

    // ---- Window tracking ----

    /// Visible application windows in front-to-back order.
    fn snapshot(&self) -> Vec<WindowInfo>;
    /// Re-reads the rects of `windows`, dropping closed/hidden ones. Returns whether anything changed.
    fn refresh_rects(&self, windows: &mut Vec<WindowInfo>) -> bool;
    fn read_rect(&self, id: WindowId) -> Option<WinRect>;
    /// True if the window set changed since the last `reset_dirty` (event-driven backends only; polling ones may always return true).
    fn is_dirty(&self) -> bool;
    fn reset_dirty(&self);
    /// Windows minimized since the previous call.
    fn take_minimized(&self) -> Vec<WindowId>;
    /// The window the user is currently dragging or resizing.
    fn moving_window(&self) -> Option<WindowId>;
    /// A full-screen app is in the foreground and the overlay should hide.
    fn fullscreen_active(&self) -> bool;

    // ---- System services ----

    /// Mouse position in screen coordinates.
    fn cursor_pos(&self) -> (i32, i32);
    /// Raises or restores the priority of the render thread while a window is dragged.
    fn set_high_priority(&mut self, on: bool);
    /// Blocks until the next display refresh. Returns `false` if unsupported, so the caller should sleep instead.
    fn wait_vsync(&mut self) -> bool;
    /// Refresh rate of the primary display in Hz, used to pace frames in the "Auto" frame-rate mode.
    fn refresh_rate(&self) -> u32 {
        DEFAULT_REFRESH_RATE
    }
    /// Human-readable list of all windows and why each one was accepted or rejected (`--dump`).
    fn dump_windows(&self) -> String;
    /// Radius of the windows' rounded top corners in overlay pixels, at the current display scale; 0 where the
    /// system draws square corners or the radius is unknown. Snow on a window lies down its corners.
    fn corner_radius(&self) -> f32 {
        0.0
    }
}

/// Radius (points) of a titled window's corners on macOS with Darwin kernel `darwin_major`: Big Sur through Sequoia
/// round them by 10 pt, Tahoe (Darwin 25) by 26 pt for the usual window with a toolbar, and macOS 27 by 20 pt.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn mac_corner_radius(darwin_major: u32) -> f32 {
    match darwin_major {
        0..=19 => 5.0,
        20..=24 => 10.0,
        25 => 26.0,
        _ => 20.0,
    }
}

/// Radius (px) of a window's top corners on a Linux desktop, by `XDG_CURRENT_DESKTOP` and the desktop's scale:
/// GNOME (libadwaita) rounds them by 12 px, KDE Plasma's Breeze by 5 px, Cinnamon's Mint-Y by 8 px (its window
/// decoration's `border-radius`); other desktops are taken as square.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
pub fn linux_corner_radius(desktop: &str, scale: f32) -> f32 {
    let desktop = desktop.to_ascii_uppercase();
    // Cinnamon first: it reports itself as "X-Cinnamon", and on some systems also lists GNOME.
    let radius = if desktop.contains("CINNAMON") {
        8.0
    } else if desktop.contains("GNOME") {
        12.0
    } else if desktop.contains("KDE") {
        5.0
    } else {
        0.0
    };
    radius * scale.max(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corner_radius_by_platform_version() {
        assert_eq!(mac_corner_radius(19), 5.0);
        assert_eq!(mac_corner_radius(24), 10.0);
        assert_eq!(mac_corner_radius(25), 26.0);
        assert_eq!(mac_corner_radius(26), 20.0);
        assert_eq!(linux_corner_radius("ubuntu:GNOME", 1.0), 12.0);
        assert_eq!(linux_corner_radius("KDE", 2.0), 10.0);
        assert_eq!(linux_corner_radius("XFCE", 1.0), 0.0);
        assert_eq!(linux_corner_radius("X-Cinnamon", 1.0), 8.0);
        assert_eq!(linux_corner_radius("X-Cinnamon:GNOME", 2.0), 16.0);
    }

    #[test]
    fn only_the_appimage_this_program_runs_from_counts() {
        let dir =
            std::env::temp_dir().join(format!("snowfall-appimage-test-{}", std::process::id()));
        let mount = dir.join("mount");
        std::fs::create_dir_all(mount.join("usr/bin")).unwrap();
        // As the running executable's path is: with its links resolved.
        let mount = mount.canonicalize().unwrap();
        let image = dir.join("Snowfall.AppImage");
        let mut bytes = b"\x7fELF\x02\x01\x01\0AI\x02".to_vec();
        bytes.resize(64, 0);
        std::fs::write(&image, &bytes).unwrap();
        let not_an_image = dir.join("notes.txt");
        std::fs::write(&not_an_image, b"just some text here").unwrap();
        let inside = mount.join("usr/bin/snowfall");
        let os = |p: &std::path::Path| p.as_os_str().to_owned();

        // Run from the image's own mount.
        assert_eq!(
            appimage_of(&inside, Some(&os(&image)), Some(&os(&mount))),
            Some(image.clone())
        );
        // Started from another AppImage: the variables are that program's, and this executable is elsewhere.
        assert_eq!(
            appimage_of(
                std::path::Path::new("/usr/bin/snowfall"),
                Some(&os(&image)),
                Some(&os(&mount))
            ),
            None
        );
        // A mount whose name merely starts the same is not the mount.
        let sibling = mount.with_file_name("mount2").join("usr/bin/snowfall");
        assert_eq!(
            appimage_of(&sibling, Some(&os(&image)), Some(&os(&mount))),
            None
        );
        // Not an AppImage, missing, or a variable unset or empty.
        assert_eq!(
            appimage_of(&inside, Some(&os(&not_an_image)), Some(&os(&mount))),
            None
        );
        assert_eq!(
            appimage_of(&inside, Some(&os(&dir.join("gone"))), Some(&os(&mount))),
            None
        );
        assert_eq!(appimage_of(&inside, Some(&os(&image)), None), None);
        assert_eq!(appimage_of(&inside, None, Some(&os(&mount))), None);
        assert_eq!(
            appimage_of(&inside, Some(&os(&image)), Some("".as_ref())),
            None
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
