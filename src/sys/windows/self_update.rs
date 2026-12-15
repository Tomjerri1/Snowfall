//! Updating an installed Snowfall in place: download the new release's installer from GitHub, check its signature,
//! run it silently and quit, so it can replace this executable and start the new one.
//!
//! The release workflow signs each installer with a key kept only in the repository's secrets and with the
//! maintainer: an ECDSA P-256 signature (over SHA-256, DER, in `<installer>.sig`) of `signed_text`, the installer's
//! file name and SHA-256. Only the public half is here, so a release replaced on GitHub without that key is
//! refused, and so is an older signed installer offered under a newer name.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use windows::Win32::Security::Cryptography::{
    BCryptDestroyKey, BCryptHash, BCryptImportKeyPair, BCryptVerifySignature,
    BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_P256_ALG_HANDLE, BCRYPT_ECDSA_PUBLIC_P256_MAGIC,
    BCRYPT_FLAGS, BCRYPT_KEY_HANDLE, BCRYPT_SHA256_ALG_HANDLE,
};

use crate::app::AppState;
use crate::update::{
    is_safe_tag, signed_text, STATE_DOWNLOADING, STATE_UPDATE_FAILED, UPDATE_PUBLIC_KEY,
};

const DOWNLOAD_HOST: &str = "github.com";
const RELEASES_PATH: &str = "/Tomjerri1/Snowfall/releases/download";

/// Where downloaded installers are kept until they run.
fn download_dir() -> PathBuf {
    std::env::temp_dir().join("snowfall-update")
}

/// Deletes installers left over from earlier updates. One that is still running (it has just started this new
/// version) cannot be deleted yet; the next start removes it.
pub fn remove_old_downloads() {
    let _ = std::fs::remove_dir_all(download_dir());
}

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
    let signature = super::http::http_download(DOWNLOAD_HOST, &format!("{path}.sig"))?;
    let installer = super::http::http_download(DOWNLOAD_HOST, &path)?;
    let digest = sha256(&installer).ok_or("hashing failed")?;
    if !verify_signature(
        signed_text(&name, &digest).as_bytes(),
        &signature,
        &UPDATE_PUBLIC_KEY,
    ) {
        return Err("bad signature".into());
    }

    let dir = download_dir();
    remove_old_downloads();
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

fn sha256(data: &[u8]) -> Option<[u8; 32]> {
    let mut digest = [0u8; 32];
    // SAFETY: the pseudo-handle needs no setup; `digest` is exactly the SHA-256 output size.
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut digest) };
    (status.0 >= 0).then_some(digest)
}

/// Whether `signature` (DER, as `openssl dgst -sha256 -sign` writes it) is `public_key`'s ECDSA P-256 signature
/// of `data`'s SHA-256.
fn verify_signature(data: &[u8], signature: &[u8], public_key: &[u8; 64]) -> bool {
    let (Some(digest), Some(raw)) = (sha256(data), der_signature_to_raw(signature)) else {
        return false;
    };
    // BCRYPT_ECCKEY_BLOB { magic, key size } followed by X and Y.
    let mut blob = Vec::with_capacity(8 + 64);
    blob.extend(BCRYPT_ECDSA_PUBLIC_P256_MAGIC.to_le_bytes());
    blob.extend(32u32.to_le_bytes());
    blob.extend(public_key);
    let mut key = BCRYPT_KEY_HANDLE::default();
    // SAFETY: `blob` is a complete P-256 public key blob; the key handle is destroyed below.
    unsafe {
        if BCryptImportKeyPair(
            BCRYPT_ECDSA_P256_ALG_HANDLE,
            BCRYPT_KEY_HANDLE::default(),
            BCRYPT_ECCPUBLIC_BLOB,
            &mut key,
            &blob,
            0,
        )
        .0 < 0
        {
            return false;
        }
        let status = BCryptVerifySignature(key, None, &digest, &raw, BCRYPT_FLAGS(0));
        let _ = BCryptDestroyKey(key);
        status.0 == 0
    }
}

/// An ECDSA P-256 signature `SEQUENCE { INTEGER r, INTEGER s }` as the 64 bytes `r || s`.
fn der_signature_to_raw(der: &[u8]) -> Option<[u8; 64]> {
    let body = match der {
        [0x30, len, rest @ ..] if usize::from(*len) == rest.len() => rest,
        _ => return None,
    };
    let mut out = [0u8; 64];
    let mut rest = body;
    for half in out.chunks_mut(32) {
        let (value, tail) = match rest {
            [0x02, len, tail @ ..] if usize::from(*len) <= tail.len() => {
                tail.split_at(usize::from(*len))
            }
            _ => return None,
        };
        // Drop the sign byte DER adds before a high bit, then right-align in 32 bytes.
        let value = match value {
            [0, v @ ..] => v,
            v => v,
        };
        if value.is_empty() || value.len() > 32 {
            return None;
        }
        half[32 - value.len()..].copy_from_slice(value);
        rest = tail;
    }
    rest.is_empty().then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::test_vectors::*;

    #[test]
    fn sha256_matches_the_standard_test_vector() {
        let hex: String = sha256(b"abc")
            .unwrap()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn accepts_only_a_good_signature() {
        assert!(verify_signature(
            TEST_MESSAGE,
            TEST_SIGNATURE,
            &TEST_PUBLIC_KEY
        ));
        assert!(!verify_signature(
            b"Snowfall signature tesT",
            TEST_SIGNATURE,
            &TEST_PUBLIC_KEY
        ));
        assert!(!verify_signature(
            TEST_MESSAGE,
            TEST_SIGNATURE,
            &UPDATE_PUBLIC_KEY
        ));
        let mut tampered = TEST_SIGNATURE.to_vec();
        tampered[10] ^= 1;
        assert!(!verify_signature(TEST_MESSAGE, &tampered, &TEST_PUBLIC_KEY));
        assert!(!verify_signature(TEST_MESSAGE, &[], &TEST_PUBLIC_KEY));
    }

    /// BCrypt and the p256 check used on Linux and macOS agree, on the release key too.
    #[test]
    fn bcrypt_and_p256_agree() {
        for (message, key) in [
            (TEST_MESSAGE, &TEST_PUBLIC_KEY),
            (b"something else".as_slice(), &TEST_PUBLIC_KEY),
            (TEST_MESSAGE, &UPDATE_PUBLIC_KEY),
        ] {
            assert_eq!(
                verify_signature(message, TEST_SIGNATURE, key),
                crate::update::verify_p256(message, TEST_SIGNATURE, key)
            );
        }
        assert_eq!(sha256(b"abc"), Some(crate::update::sha256(b"abc")));
    }

    #[test]
    fn reads_der_signatures() {
        // Short integers are right-aligned; a leading sign byte is dropped.
        let der = [0x30, 0x07, 0x02, 0x01, 0x05, 0x02, 0x02, 0x00, 0x80];
        let raw = der_signature_to_raw(&der).unwrap();
        assert_eq!(raw[31], 5);
        assert_eq!(raw[63], 0x80);
        assert!(raw[..31].iter().chain(&raw[32..63]).all(|&b| b == 0));
        assert!(der_signature_to_raw(&[0x30, 0x03, 0x02, 0x01]).is_none());
        assert!(der_signature_to_raw(&[0x30, 0x00]).is_none());
    }
}
