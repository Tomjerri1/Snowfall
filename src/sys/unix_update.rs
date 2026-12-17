//! Updating Snowfall on Linux and macOS: download the new release's file for the way this copy was installed, check
//! its signature (see `crate::update::signed_text`), and put it in place:
//!
//! - the bare binary (release archive) and the AppImage replace themselves, and the new version starts once this
//!   process has quit;
//! - Snowfall.app (macOS) replaces its bundle and starts again the same way;
//! - the Debian package is installed system-wide, so the new package is opened in the system's software installer,
//!   which asks for the password.
//!
//! A copy in a folder the user cannot write to cannot replace itself; the settings window then offers the release
//! page.

use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::app::AppState;
use crate::update::{
    is_newer, is_safe_tag, sha256, signed_text, verify_p256, STATE_DOWNLOADING,
    STATE_INSTALLER_OPENED, STATE_UPDATE_FAILED, UPDATE_PUBLIC_KEY,
};

#[cfg(target_os = "macos")]
const PLATFORM: &str = "macos-universal";
#[cfg(not(target_os = "macos"))]
const PLATFORM: &str = "linux-x64";

const RELEASES_URL: &str = "https://github.com/Tomjerri1/Snowfall/releases/download";

/// How this copy of Snowfall was installed: it decides what an update downloads and how it is put in place.
#[derive(Debug, PartialEq)]
// Each platform makes only its own kinds.
#[allow(dead_code)]
enum Install {
    /// The bare binary from the release archive, wherever it was extracted.
    Binary(PathBuf),
    /// An AppImage file (Linux).
    AppImage(PathBuf),
    /// The Debian package (`/usr/bin/snowfall`, owned by root).
    Deb,
    /// Snowfall.app (macOS), by the bundle's path.
    MacApp(PathBuf),
}

impl Install {
    /// The release file this kind of install updates from.
    fn asset(&self, tag: &str) -> String {
        match self {
            Install::Binary(_) => format!("snowfall-{tag}-{PLATFORM}.tar.gz"),
            Install::AppImage(_) => format!("snowfall-{tag}-linux-x86_64.AppImage"),
            Install::Deb => format!("snowfall-{tag}-linux-amd64.deb"),
            Install::MacApp(_) => format!("snowfall-{tag}-macos-app.tar.gz"),
        }
    }
}

/// The app bundle `exe` runs from, if it is `<name>.app/Contents/MacOS/<exe>`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn app_bundle(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| bundle.to_path_buf())
}

/// How the running copy was installed.
fn detect() -> Result<Install, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // After an earlier update replaced the binary, Linux reports the running one as `<path> (deleted)`.
    let exe = match exe.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
        Some(path) => PathBuf::from(path),
        None => exe,
    };
    #[cfg(target_os = "macos")]
    if let Some(bundle) = app_bundle(&exe) {
        return Ok(Install::MacApp(bundle));
    }
    #[cfg(not(target_os = "macos"))]
    {
        // An AppImage runs from a temporary mount and names its own file in `APPIMAGE`.
        if let Some(appimage) = std::env::var_os("APPIMAGE").map(PathBuf::from) {
            if appimage.is_file() {
                return Ok(Install::AppImage(appimage));
            }
        }
        if exe == Path::new("/usr/bin/snowfall")
            && Path::new("/var/lib/dpkg/info/snowfall.list").exists()
        {
            return Ok(Install::Deb);
        }
    }
    Ok(Install::Binary(exe))
}

/// What to do after the update was put in place.
enum Outcome {
    /// Start this program once this process has quit.
    Relaunch(PathBuf),
    /// The system installer has the new package; this copy keeps running until the user restarts it.
    InstallerOpened,
}

/// Downloads and installs release `tag` on a background thread. When the new version is in place it starts after
/// this process, which quits; when the system installer has it, `state.update_state` becomes
/// `STATE_INSTALLER_OPENED`; on a failure, `STATE_UPDATE_FAILED`.
pub fn start(state: &Arc<AppState>, tag: String) {
    state
        .update_state
        .store(STATE_DOWNLOADING, Ordering::Release);
    let state = state.clone();
    std::thread::spawn(move || {
        crate::config::save(&state);
        // Quit only once the new version is in place and set to start after this process: if the helper cannot be
        // started, keep running (the new version starts next time) and offer the release page.
        let outcome = update(&tag).and_then(|outcome| match outcome {
            Outcome::Relaunch(program) => relaunch_after_exit(&program, std::process::id())
                .map(|()| Outcome::Relaunch(program))
                .map_err(|e| e.to_string()),
            other => Ok(other),
        });
        match outcome {
            Ok(Outcome::Relaunch(_)) => state.quit.store(true, Ordering::Relaxed),
            Ok(Outcome::InstallerOpened) => state
                .update_state
                .store(STATE_INSTALLER_OPENED, Ordering::Release),
            Err(_) => state
                .update_state
                .store(STATE_UPDATE_FAILED, Ordering::Release),
        }
    });
}

/// Downloads release `tag`'s file `name` and returns it if its signature is good.
fn download_verified(tag: &str, name: &str) -> Result<Vec<u8>, String> {
    let url = format!("{RELEASES_URL}/{tag}/{name}");
    let signature = super::curl_http::http_download(&format!("{url}.sig"))?;
    let data = super::curl_http::http_download(&url)?;
    if !verify_p256(
        signed_text(name, &sha256(&data)).as_bytes(),
        &signature,
        &UPDATE_PUBLIC_KEY,
    ) {
        return Err("bad signature".into());
    }
    Ok(data)
}

/// A fresh folder with an unguessable name that only this user can enter, created new: another user cannot prepare
/// it in a shared /tmp and swap what is unpacked there.
fn private_folder() -> Result<PathBuf, String> {
    let work = std::env::temp_dir().join(format!("snowfall-update-{:016x}", rand::random::<u64>()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&work)
        .map_err(|e| e.to_string())?;
    Ok(work)
}

/// Puts release `tag` in place for this kind of install.
fn update(tag: &str) -> Result<Outcome, String> {
    // Only ever forward, and only a plain tag goes into the URL and file names.
    if !is_safe_tag(tag) || !is_newer(env!("CARGO_PKG_VERSION"), tag) {
        return Err("unexpected tag".into());
    }
    let install = detect()?;
    let name = install.asset(tag);
    let data = download_verified(tag, &name)?;
    match install {
        Install::Binary(exe) => {
            let dir = exe.parent().ok_or("no folder")?.to_path_buf();
            let work = private_folder()?;
            let stem = name.trim_end_matches(".tar.gz");
            let result = unpack_and_swap(&data, &name, stem, &work, &dir, &exe);
            let _ = std::fs::remove_dir_all(&work);
            result.map(|()| Outcome::Relaunch(exe))
        }
        Install::AppImage(path) => {
            replace_file(&path, &mut data.as_slice())?;
            Ok(Outcome::Relaunch(path))
        }
        Install::MacApp(bundle) => {
            let work = private_folder()?;
            let result = unpack(&data, &name, &work)
                .and_then(|()| swap_bundle(&work.join("Snowfall.app"), &bundle));
            let _ = std::fs::remove_dir_all(&work);
            result.map(|()| Outcome::Relaunch(bundle.join("Contents/MacOS/snowfall")))
        }
        Install::Deb => {
            // Kept for the installer, which reads it after this returns; the system cleans its temporary folder.
            let package = private_folder()?.join(&name);
            std::fs::write(&package, &data).map_err(|e| e.to_string())?;
            // xdg-open hands the file to the desktop's handler and returns; its status says whether it could.
            let opened = Command::new("xdg-open")
                .arg(&package)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|e| e.to_string())?;
            if opened.success() {
                Ok(Outcome::InstallerOpened)
            } else {
                Err(format!("xdg-open failed: {opened}"))
            }
        }
    }
}

/// Unpacks the `.tar.gz` `archive` (named `name`) into `work`.
fn unpack(archive: &[u8], name: &str, work: &Path) -> Result<(), String> {
    let tgz = work.join(name);
    std::fs::write(&tgz, archive).map_err(|e| e.to_string())?;
    let status = Command::new(super::system_tool("tar"))
        .arg("-xzf")
        .arg(&tgz)
        .arg("-C")
        .arg(work)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&tgz);
    if status.success() {
        Ok(())
    } else {
        Err("bad archive".into())
    }
}

fn unpack_and_swap(
    archive: &[u8],
    name: &str,
    stem: &str,
    work: &Path,
    dir: &Path,
    exe: &Path,
) -> Result<(), String> {
    unpack(archive, name, work)?;
    let new_binary = work.join(stem).join("snowfall");
    if !dir.is_dir() || !new_binary.is_file() {
        return Err("bad archive".into());
    }
    let mut file = std::fs::File::open(&new_binary).map_err(|e| e.to_string())?;
    replace_file(exe, &mut file)
}

/// Replaces the executable `target` with what `source` holds. Staged next to it, on the same file system, in a file
/// of this attempt's own, written to disk, then swapped in with one rename: a running process keeps its old file,
/// and the path never holds a half-written program, even after a power loss.
fn replace_file(target: &Path, source: &mut impl std::io::Read) -> Result<(), String> {
    let dir = target.parent().ok_or("no folder")?;
    let staged = dir.join(format!(".snowfall.update-{:016x}", rand::random::<u64>()));
    let swapped = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(&staged)
        .and_then(|mut file| {
            std::io::copy(source, &mut file)?;
            // The mode given at creation is narrowed by the umask.
            file.set_permissions(std::fs::Permissions::from_mode(0o755))?;
            // On macOS this is F_FULLFSYNC.
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&staged, target));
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

/// Replaces the app bundle `bundle` with `new_bundle`: copied next to it first (same volume), then the old one is
/// moved aside and the new one into its place, two renames a moment apart. The running process keeps its files.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn swap_bundle(new_bundle: &Path, bundle: &Path) -> Result<(), String> {
    if !new_bundle.join("Contents/MacOS/snowfall").is_file() {
        return Err("bad archive".into());
    }
    let dir = bundle.parent().ok_or("no folder")?;
    let id = rand::random::<u64>();
    let staged = dir.join(format!(".Snowfall.app.update-{id:016x}"));
    let old = dir.join(format!(".Snowfall.app.old-{id:016x}"));
    // `cp -pR` keeps modes, times and symlinks, and so the bundle's code signature.
    let copied = Command::new(super::system_tool("cp"))
        .arg("-pR")
        .arg(new_bundle)
        .arg(&staged)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if !copied.success() {
        let _ = std::fs::remove_dir_all(&staged);
        return Err("cannot write next to the app".into());
    }
    if let Err(e) = std::fs::rename(bundle, &old) {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(e.to_string());
    }
    if let Err(e) = std::fs::rename(&staged, bundle) {
        // Put the old app back.
        let _ = std::fs::rename(&old, bundle);
        let _ = std::fs::remove_dir_all(&staged);
        return Err(e.to_string());
    }
    let _ = std::fs::remove_dir_all(&old);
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
        .env(crate::update::RELAUNCHED_ENV, "1")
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
    fn each_kind_of_install_updates_from_its_own_file() {
        let tag = "v0.1.6";
        assert_eq!(
            Install::Binary(PathBuf::from("/x/snowfall")).asset(tag),
            format!("snowfall-v0.1.6-{PLATFORM}.tar.gz")
        );
        assert_eq!(
            Install::AppImage(PathBuf::from("/x/a.AppImage")).asset(tag),
            "snowfall-v0.1.6-linux-x86_64.AppImage"
        );
        assert_eq!(Install::Deb.asset(tag), "snowfall-v0.1.6-linux-amd64.deb");
        assert_eq!(
            Install::MacApp(PathBuf::from("/Applications/Snowfall.app")).asset(tag),
            "snowfall-v0.1.6-macos-app.tar.gz"
        );
    }

    #[test]
    fn finds_the_app_bundle_it_runs_from() {
        assert_eq!(
            app_bundle(Path::new(
                "/Applications/Snowfall.app/Contents/MacOS/snowfall"
            )),
            Some(PathBuf::from("/Applications/Snowfall.app"))
        );
        assert_eq!(app_bundle(Path::new("/Users/me/bin/snowfall")), None);
        assert_eq!(app_bundle(Path::new("/x/Contents/MacOS/snowfall")), None);
    }

    #[test]
    fn replaces_an_appimage_in_place() {
        let root = scratch("appimage");
        let appimage = root.join("Snowfall.AppImage");
        std::fs::write(&appimage, b"old").unwrap();
        replace_file(&appimage, &mut b"new".as_slice()).unwrap();
        assert_eq!(std::fs::read(&appimage).unwrap(), b"new");
        assert_eq!(
            std::fs::metadata(&appimage).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn swaps_in_a_new_app_bundle() {
        let root = scratch("bundle");
        let make = |dir: &Path, content: &[u8]| {
            std::fs::create_dir_all(dir.join("Contents/MacOS")).unwrap();
            std::fs::write(dir.join("Contents/MacOS/snowfall"), content).unwrap();
            std::fs::write(dir.join("Contents/Info.plist"), content).unwrap();
        };
        let installed = root.join("Applications/Snowfall.app");
        let new = root.join("work/Snowfall.app");
        make(&installed, b"old");
        make(&new, b"new");
        swap_bundle(&new, &installed).unwrap();
        assert_eq!(
            std::fs::read(installed.join("Contents/MacOS/snowfall")).unwrap(),
            b"new"
        );
        // Only the app is left in Applications: no staged or old copy.
        assert_eq!(
            std::fs::read_dir(root.join("Applications"))
                .unwrap()
                .count(),
            1
        );
        // A download without the app inside changes nothing.
        let empty = root.join("work/Empty.app");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(swap_bundle(&empty, &installed).is_err());
        assert_eq!(
            std::fs::read(installed.join("Contents/MacOS/snowfall")).unwrap(),
            b"new"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn relaunches_only_after_the_old_process_has_exited() {
        let root = scratch("relaunch");
        let marker = root.join("started");
        let exe = root.join("fake-snowfall");
        // Writes the marker only once it is all there, so the check below never reads half of it.
        std::fs::write(
            &exe,
            format!(
                "#!/bin/sh\nprintf '%s' \"${}\" > '{m}.tmp' && mv '{m}.tmp' '{m}'\n",
                crate::update::RELAUNCHED_ENV,
                m = marker.display()
            ),
        )
        .unwrap();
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
        // Told it is the relaunch, so it waits for the old copy's instance lock.
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "1");
        let _ = std::fs::remove_dir_all(&root);
    }
}
