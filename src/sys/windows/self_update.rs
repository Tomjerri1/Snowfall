//! Updating an installed Snowfall in place: download the new release's installer from GitHub, check it against
//! the release's SHA-256 file, run it silently and quit, so it can replace this executable and start the new one.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};

use crate::app::AppState;
use crate::update::{STATE_DOWNLOADING, STATE_UPDATE_FAILED};

const DOWNLOAD_HOST: &str = "github.com";
const RELEASES_PATH: &str = "/Tomjerri1/Snowfall/releases/download";

/// Whether this copy was installed by the installer (and so can be updated by the next one), not unpacked from the
/// zip: the installer leaves its uninstaller next to the executable.
pub fn is_installed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("unins000.exe")))
        .is_some_and(|uninstaller| uninstaller.is_file())
}

/// Downloads and starts the installer of release `tag` on a background thread, then asks the app to quit. On a
/// failure `state.update_state` becomes `STATE_UPDATE_FAILED`. `done` runs on that thread when it has finished.
pub fn start(state: &Arc<AppState>, tag: String, done: impl FnOnce() + Send + 'static) {
    state
        .update_state
        .store(STATE_DOWNLOADING, Ordering::Release);
    let state = state.clone();
    std::thread::spawn(move || {
        // Saved before the installer starts: it may end this process before the frame loop has quit.
        crate::config::save(&state);
        match download_and_run(&tag) {
            Ok(()) => state.quit.store(true, Ordering::Relaxed),
            Err(_) => state
                .update_state
                .store(STATE_UPDATE_FAILED, Ordering::Release),
        }
        done();
    });
}

fn download_and_run(tag: &str) -> Result<(), String> {
    // Only ever forward: the release must be strictly newer than this build.
    if !is_safe_tag(tag) || !crate::update::is_newer(env!("CARGO_PKG_VERSION"), tag) {
        return Err("unexpected tag".into());
    }
    let name = format!("snowfall-{tag}-windows-x64-setup.exe");
    let path = format!("{RELEASES_PATH}/{tag}/{name}");
    let sums = super::http::http_download(DOWNLOAD_HOST, &format!("{path}.sha256"))?;
    let expected = parse_sha256_file(&String::from_utf8_lossy(&sums)).ok_or("bad checksum file")?;
    let installer = super::http::http_download(DOWNLOAD_HOST, &path)?;
    if sha256_hex(&installer)? != expected {
        return Err("checksum mismatch".into());
    }

    let dir = std::env::temp_dir().join("snowfall-update");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file: PathBuf = dir.join(name);
    std::fs::write(&file, &installer).map_err(|e| e.to_string())?;

    // Keep autostart as the settings switch has it (the installer would otherwise apply its own last choice), and
    // have the installer start the new version when it is done.
    let autostart = if super::autostart::is_enabled() {
        "/MERGETASKS=autostart"
    } else {
        "/MERGETASKS=!autostart"
    };
    // Update this copy, wherever it is, not whichever install of the app the installer remembers last.
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut dir_arg = std::ffi::OsString::from("/DIR=");
    dir_arg.push(exe.parent().ok_or("no install directory")?.as_os_str());
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    std::process::Command::new(&file)
        .args([
            "/SILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/RELAUNCH=1",
            autostart,
        ])
        .arg(&dir_arg)
        .creation_flags(DETACHED_PROCESS)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// A release tag safe to put into a URL and a file name, such as `v0.1.5` or `v0.1.5-pr.1`.
fn is_safe_tag(tag: &str) -> bool {
    tag.starts_with('v')
        && tag.len() <= 32
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// The hash from a `sha256sum`-style line (`<64 hex digits>  <file name>`), in lowercase.
fn parse_sha256_file(text: &str) -> Option<String> {
    let hash = text.split_whitespace().next()?.to_ascii_lowercase();
    (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hash)
}

fn sha256_hex(data: &[u8]) -> Result<String, String> {
    let mut digest = [0u8; 32];
    // SAFETY: the pseudo-handle needs no setup; `digest` is exactly the SHA-256 output size.
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut digest) };
    if status.0 < 0 {
        return Err("hashing failed".into());
    }
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_the_standard_test_vector() {
        assert_eq!(
            sha256_hex(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn reads_the_release_checksum_file() {
        let hash = "E54A96672319D5ED4A8E7BA6FB23102B5FEDBA23CCAB83F9A1B2C3D4E5F60718";
        let line = format!("{hash}  snowfall-v0.1.4-windows-x64-setup.exe\r\n");
        assert_eq!(parse_sha256_file(&line), Some(hash.to_ascii_lowercase()));
        assert!(parse_sha256_file("").is_none());
        assert!(parse_sha256_file("abc  file").is_none());
    }

    #[test]
    fn only_plain_release_tags_go_into_urls() {
        assert!(is_safe_tag("v0.1.5"));
        assert!(is_safe_tag("v0.1.5-pr.1"));
        assert!(!is_safe_tag("0.1.5"));
        assert!(!is_safe_tag("v0.1.5/../x"));
        assert!(!is_safe_tag("v0.1.5+build"));
    }
}
