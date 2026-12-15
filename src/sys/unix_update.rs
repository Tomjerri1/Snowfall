//! Updating Snowfall on Linux and macOS in place: download the new release's archive from GitHub, check its
//! signature (see `crate::update::signed_text`), swap the new binary in for the running one, and start it once this
//! process has quit. A binary in a folder the user cannot write to (installed system-wide) cannot be updated this
//! way; the tray then offers the release page instead.

use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::app::AppState;
use crate::update::{
    is_newer, is_safe_tag, sha256, signed_text, verify_p256, STATE_DOWNLOADING,
    STATE_UPDATE_FAILED, UPDATE_PUBLIC_KEY,
};

#[cfg(target_os = "macos")]
const PLATFORM: &str = "macos-universal";
#[cfg(not(target_os = "macos"))]
const PLATFORM: &str = "linux-x64";

const RELEASES_URL: &str = "https://github.com/Tomjerri1/Snowfall/releases/download";

/// Downloads and installs release `tag` on a background thread, then starts it and asks this process to quit. On a
/// failure `state.update_state` becomes `STATE_UPDATE_FAILED`.
pub fn start(state: &Arc<AppState>, tag: String) {
    state
        .update_state
        .store(STATE_DOWNLOADING, Ordering::Release);
    let state = state.clone();
    std::thread::spawn(move || {
        crate::config::save(&state);
        // Quit only once the new binary is in place and set to start after this process: if the helper cannot be
        // started, keep running (the new version starts next time) and offer the release page.
        let relaunched = install(&tag).and_then(|exe| {
            relaunch_after_exit(&exe, std::process::id()).map_err(|e| e.to_string())
        });
        match relaunched {
            Ok(()) => state.quit.store(true, Ordering::Relaxed),
            Err(_) => state
                .update_state
                .store(STATE_UPDATE_FAILED, Ordering::Release),
        }
    });
}

/// Replaces the running binary with release `tag`'s and returns its path.
fn install(tag: &str) -> Result<PathBuf, String> {
    // Only ever forward, and only a plain tag goes into the URL and file names.
    if !is_safe_tag(tag) || !is_newer(env!("CARGO_PKG_VERSION"), tag) {
        return Err("unexpected tag".into());
    }
    let stem = format!("snowfall-{tag}-{PLATFORM}");
    let name = format!("{stem}.tar.gz");
    let url = format!("{RELEASES_URL}/{tag}/{name}");
    let signature = super::curl_http::http_download(&format!("{url}.sig"))?;
    let archive = super::curl_http::http_download(&url)?;
    if !verify_p256(
        signed_text(&name, &sha256(&archive)).as_bytes(),
        &signature,
        &UPDATE_PUBLIC_KEY,
    ) {
        return Err("bad signature".into());
    }

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("no folder")?.to_path_buf();
    // A fresh folder with an unguessable name that only this user can enter, created new: another user cannot
    // prepare it in a shared /tmp and swap the unpacked binary.
    let work = std::env::temp_dir().join(format!("snowfall-update-{:016x}", rand::random::<u64>()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&work)
        .map_err(|e| e.to_string())?;
    let result = unpack_and_swap(&archive, &name, &stem, &work, &dir, &exe);
    let _ = std::fs::remove_dir_all(&work);
    result.map(|()| exe)
}

fn unpack_and_swap(
    archive: &[u8],
    name: &str,
    stem: &str,
    work: &Path,
    dir: &Path,
    exe: &Path,
) -> Result<(), String> {
    let tgz = work.join(name);
    std::fs::write(&tgz, archive).map_err(|e| e.to_string())?;
    let status = Command::new("tar")
        .arg("-xzf")
        .arg(&tgz)
        .arg("-C")
        .arg(work)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    let new_binary = work.join(stem).join("snowfall");
    if !status.success() || !new_binary.is_file() {
        return Err("bad archive".into());
    }
    // Staged next to the running binary, on the same file system, in a file of this attempt's own, written to disk,
    // then swapped in with one rename: the running process keeps its old file, and the path never holds a
    // half-written binary, even after a power loss.
    let staged = dir.join(format!(".snowfall.update-{:016x}", rand::random::<u64>()));
    let swapped = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(&staged)
        .and_then(|mut file| {
            std::io::copy(&mut std::fs::File::open(&new_binary)?, &mut file)?;
            // The mode given at creation is narrowed by the umask.
            file.set_permissions(std::fs::Permissions::from_mode(0o755))?;
            // On macOS this is F_FULLFSYNC.
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&staged, exe));
    if let Err(e) = swapped {
        let _ = std::fs::remove_file(&staged);
        return Err(e.to_string());
    }
    // Make the rename itself durable. Not every system can sync a folder; the swap is done either way.
    if let Ok(folder) = std::fs::File::open(dir) {
        let _ = folder.sync_all();
    }
    Ok(())
}

/// Starts `exe` once process `pid` (this one) has exited, so the old and new overlays and tray icons never overlap.
fn relaunch_after_exit(exe: &Path, pid: u32) -> std::io::Result<()> {
    Command::new("/bin/sh")
        .arg("-c")
        // Waits at most 10 s, in case the old process lingers unreaped.
        .arg(r#"i=0; while kill -0 "$1" 2>/dev/null && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done; exec "$0""#)
        .arg(exe)
        .arg(pid.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn scratch(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("snowfall-test-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn swaps_in_the_binary_from_a_release_archive() {
        let root = scratch("swap");
        let stem = "snowfall-v9.9.9-test";
        let name = format!("{stem}.tar.gz");
        // An archive laid out like a release one.
        std::fs::create_dir_all(root.join("src").join(stem)).unwrap();
        std::fs::write(root.join("src").join(stem).join("snowfall"), b"new").unwrap();
        let status = Command::new("tar")
            .arg("-czf")
            .arg(root.join(&name))
            .arg("-C")
            .arg(root.join("src"))
            .arg(stem)
            .status()
            .unwrap();
        assert!(status.success());
        let archive = std::fs::read(root.join(&name)).unwrap();

        let install = root.join("install");
        std::fs::create_dir_all(&install).unwrap();
        let exe = install.join("snowfall");
        std::fs::write(&exe, b"old").unwrap();
        std::fs::create_dir(root.join("work")).unwrap();
        unpack_and_swap(&archive, &name, stem, &root.join("work"), &install, &exe).unwrap();

        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        assert_eq!(
            std::fs::metadata(&exe).unwrap().permissions().mode() & 0o777,
            0o755
        );
        // Only the binary is left: no staging file.
        assert_eq!(std::fs::read_dir(&install).unwrap().count(), 1);
        // A broken archive leaves the binary alone.
        std::fs::create_dir(root.join("work2")).unwrap();
        assert!(
            unpack_and_swap(b"junk", &name, stem, &root.join("work2"), &install, &exe).is_err()
        );
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn relaunches_only_after_the_old_process_has_exited() {
        let root = scratch("relaunch");
        let marker = root.join("started");
        let exe = root.join("fake-snowfall");
        std::fs::write(&exe, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut old = Command::new("sleep").arg("1").spawn().unwrap();

        relaunch_after_exit(&exe, old.id()).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            !marker.exists(),
            "started while the old process was running"
        );
        old.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(marker.exists(), "not started after the old process exited");
        let _ = std::fs::remove_dir_all(&root);
    }
}
