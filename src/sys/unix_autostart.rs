//! Autostart on Linux and macOS, the counterpart of the Windows Run entry: a file in the user's own folders that
//! the desktop reads at login.
//!
//! - Linux (and other XDG desktops): `$XDG_CONFIG_HOME/autostart/snowfall.desktop` (or `~/.config/autostart/...`),
//!   started at login by GNOME, KDE, Xfce, Cinnamon, MATE, LXQt and others.
//! - macOS: the LaunchAgent `~/Library/LaunchAgents/io.github.tomjerri1.snowfall.plist`, run once at login.
//!
//! The file names this executable. The updater replaces the binary at the same path, so it stays valid. An AppImage
//! downloaded by hand usually lands under a new name; started from there, it moves an existing entry over to itself
//! (`follow_appimage`), so login does not keep starting the old image or nothing at all.

/// Label of the macOS LaunchAgent, and the name of its file.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const LAUNCH_AGENT_LABEL: &str = "io.github.tomjerri1.snowfall";

/// `path` as a quoted argument of a desktop entry's `Exec` key. Inside the quotes `"`, `` ` ``, `$` and `\` are
/// escaped with a backslash; then, as for any string value, every backslash is doubled. `None` for a path that
/// cannot be written on one line, or that holds a `%`: the spec escapes it as `%%`, but GLib looks the program up
/// before it undoes that, so GNOME would not start it.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn exec_argument(path: &str) -> Option<String> {
    if path.contains(['\n', '\r', '%']) {
        return None;
    }
    let mut quoted = String::from("\"");
    for c in path.chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    Some(quoted)
}

/// The desktop entry that starts `exe` at login.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn desktop_entry(exe: &str) -> Option<String> {
    Some(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Snowfall\n\
         Comment=Snow on your desktop\n\
         Exec={}\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n",
        exec_argument(exe)?
    ))
}

/// Whether a desktop entry's text leaves it switched on: desktops honour `Hidden=true`, and GNOME also
/// `X-GNOME-Autostart-enabled=false`, to switch an autostart entry off without deleting it.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn desktop_entry_enabled(text: &str) -> bool {
    !text.lines().any(|line| {
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        let (key, value) = (key.trim(), value.trim());
        (key == "Hidden" && value.eq_ignore_ascii_case("true"))
            || (key == "X-GNOME-Autostart-enabled" && value.eq_ignore_ascii_case("false"))
    })
}

/// The text of a switched-on desktop entry with its `Exec` line pointed at `exe`, or `None` when it already
/// starts `exe`, is switched off, has no `Exec` line, or `exe` cannot be written in one.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn retargeted_entry(text: &str, exe: &str) -> Option<String> {
    if !desktop_entry_enabled(text) {
        return None;
    }
    let exec = format!("Exec={}", exec_argument(exe)?);
    let mut found = false;
    let mut changed = false;
    let mut out = String::with_capacity(text.len() + exec.len());
    for line in text.lines() {
        let is_exec = !found
            && line
                .split_once('=')
                .is_some_and(|(key, _)| key.trim() == "Exec");
        if is_exec {
            found = true;
            changed = line != exec;
            out.push_str(&exec);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    (found && changed).then_some(out)
}

/// `text` with the five XML special characters escaped.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// The LaunchAgent that starts `exe` once at login, in the user's graphical session only.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn launch_agent(exe: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{LAUNCH_AGENT_LABEL}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>{}</string>\n\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>LimitLoadToSessionType</key>\n\
         \t<string>Aqua</string>\n\
         </dict>\n\
         </plist>\n",
        xml_escape(exe)
    )
}

#[cfg(unix)]
mod files {
    use std::path::PathBuf;

    /// The autostart file and what it should hold for this executable.
    fn entry() -> Option<(PathBuf, Option<String>)> {
        let home = || std::env::var_os("HOME").map(PathBuf::from);
        // Run from an AppImage, the executable is inside its temporary mount; the AppImage file itself is what
        // starts it again.
        let exe = std::env::var_os("APPIMAGE")
            .map(PathBuf::from)
            .filter(|path| path.is_file())
            .or_else(|| std::env::current_exe().ok());
        // After an update replaced the binary, Linux reports the running one as `<path> (deleted)`: the new binary
        // is at `<path>`.
        let exe = exe
            .as_ref()
            .and_then(|p| p.to_str())
            .map(|p| p.strip_suffix(" (deleted)").unwrap_or(p));
        #[cfg(target_os = "macos")]
        {
            let path = home()?
                .join("Library/LaunchAgents")
                .join(format!("{}.plist", super::LAUNCH_AGENT_LABEL));
            Some((path, exe.map(super::launch_agent)))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let config = match std::env::var_os("XDG_CONFIG_HOME") {
                Some(dir) if !dir.is_empty() => PathBuf::from(dir),
                _ => home()?.join(".config"),
            };
            let path = config.join("autostart").join("snowfall.desktop");
            Some((path, exe.and_then(super::desktop_entry)))
        }
    }

    /// Whether Snowfall starts at login.
    pub fn is_enabled() -> bool {
        let Some((path, _)) = entry() else {
            return false;
        };
        match std::fs::read_to_string(path) {
            #[cfg(target_os = "macos")]
            Ok(_) => true,
            #[cfg(not(target_os = "macos"))]
            Ok(text) => super::desktop_entry_enabled(&text),
            Err(_) => false,
        }
    }

    /// Makes Snowfall start at login (this executable) or stop doing so. Returns whether the change was made.
    pub fn set_enabled(on: bool) -> bool {
        let Some((path, contents)) = entry() else {
            return false;
        };
        if !on {
            return match std::fs::remove_file(&path) {
                Ok(()) => true,
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            };
        }
        let (Some(contents), Some(dir)) = (contents, path.parent()) else {
            return false;
        };
        // Written whole to a file of its own, then renamed over the entry: the desktop never reads half a file.
        // Readable by all, writable only by the owner, whatever the umask: launchd ignores an agent that others
        // can write to.
        use std::os::unix::fs::PermissionsExt;
        let tmp = path.with_extension("tmp");
        std::fs::create_dir_all(dir).is_ok()
            && std::fs::write(&tmp, contents).is_ok()
            && std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)).is_ok()
            && std::fs::rename(&tmp, &path).is_ok()
    }

    /// Run from an AppImage, points a switched-on autostart entry at this image if it names another file. Leaves
    /// alone an entry that is off, and every other way of running (a cargo build must not take the entry over).
    #[cfg(not(target_os = "macos"))]
    pub fn follow_appimage() {
        let Some(image) = std::env::var_os("APPIMAGE")
            .map(PathBuf::from)
            .filter(|path| path.is_file())
        else {
            return;
        };
        let (Some((path, _)), Some(image)) = (entry(), image.to_str()) else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        if let Some(text) = super::retargeted_entry(&text, image) {
            use std::os::unix::fs::PermissionsExt;
            let tmp = path.with_extension("tmp");
            let _ = std::fs::write(&tmp, text).is_ok()
                && std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)).is_ok()
                && std::fs::rename(&tmp, &path).is_ok();
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub use files::follow_appimage;
#[cfg(unix)]
pub use files::{is_enabled, set_enabled};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_quotes_and_escapes_the_path() {
        assert_eq!(
            exec_argument("/opt/snowfall/snowfall").unwrap(),
            "\"/opt/snowfall/snowfall\""
        );
        assert_eq!(
            exec_argument("/home/a b/$x`y\"z\\w").unwrap(),
            "\"/home/a b/\\\\$x\\\\`y\\\\\"z\\\\\\\\w\""
        );
        assert!(exec_argument("/tmp/100%done/snowfall").is_none());
        assert!(exec_argument("/tmp/bad\nname").is_none());
    }

    #[test]
    fn the_desktop_entry_starts_this_executable() {
        let entry = desktop_entry("/home/me/bin/snowfall").unwrap();
        assert!(entry.starts_with("[Desktop Entry]\n"));
        assert!(entry.contains("\nType=Application\n"));
        assert!(entry.contains("\nExec=\"/home/me/bin/snowfall\"\n"));
        assert!(desktop_entry_enabled(&entry));
    }

    #[test]
    fn a_hidden_desktop_entry_is_off() {
        assert!(!desktop_entry_enabled("[Desktop Entry]\nHidden=true\n"));
        assert!(!desktop_entry_enabled(
            "[Desktop Entry]\nX-GNOME-Autostart-enabled=false\n"
        ));
        assert!(!desktop_entry_enabled("[Desktop Entry]\nHidden\t=\ttrue\n"));
        assert!(desktop_entry_enabled("[Desktop Entry]\nHidden=false\n"));
    }

    #[test]
    fn a_new_appimage_takes_over_the_entry() {
        let old = desktop_entry("/home/me/Snowfall-0.1.6.AppImage").unwrap();
        let new = retargeted_entry(&old, "/home/me/Snowfall-0.1.7.AppImage").unwrap();
        assert!(new.contains("\nExec=\"/home/me/Snowfall-0.1.7.AppImage\"\n"));
        assert!(!new.contains("0.1.6"));
        assert!(new.contains("\nName=Snowfall\n"));
        // Already pointing here, switched off, or with no Exec line: nothing to write.
        assert!(retargeted_entry(&new, "/home/me/Snowfall-0.1.7.AppImage").is_none());
        assert!(
            retargeted_entry(&format!("{old}Hidden=true\n"), "/home/me/new.AppImage").is_none()
        );
        assert!(
            retargeted_entry("[Desktop Entry]\nName=Snowfall\n", "/home/me/new.AppImage").is_none()
        );
    }

    #[test]
    fn the_launch_agent_names_this_executable_escaped() {
        let plist = launch_agent("/Users/me/Tom & Jerry/snowfall");
        assert!(plist.contains("<string>io.github.tomjerri1.snowfall</string>"));
        assert!(plist.contains("<string>/Users/me/Tom &amp; Jerry/snowfall</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>\n\t<true/>"));
    }
}
