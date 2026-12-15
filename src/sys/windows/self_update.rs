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
use crate::update::{STATE_DOWNLOADING, STATE_UPDATE_FAILED};

const DOWNLOAD_HOST: &str = "github.com";
const RELEASES_PATH: &str = "/Tomjerri1/Snowfall/releases/download";

/// The public key (P-256 point, X then Y) that release installers are signed with.
const UPDATE_PUBLIC_KEY: [u8; 64] = [
    0xc3, 0x5a, 0x29, 0x9d, 0xb9, 0xc6, 0x7f, 0x08, 0xca, 0x66, 0xa3, 0xcf, 0x0a, 0x97, 0x13, 0xb9,
    0xe9, 0x15, 0x04, 0x34, 0x7c, 0xb9, 0x57, 0x40, 0x53, 0x9f, 0xa6, 0xef, 0x7c, 0x63, 0x57, 0x64,
    0x69, 0x26, 0xd0, 0xb8, 0xf7, 0xfb, 0x61, 0xa0, 0xee, 0x6d, 0xa7, 0x00, 0x64, 0xb7, 0x2f, 0xcd,
    0x37, 0x8b, 0x07, 0x8d, 0x66, 0x04, 0x79, 0x8d, 0x5c, 0x63, 0x10, 0xb8, 0x72, 0x3c, 0x55, 0x54,
];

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

/// What the release workflow signs for an installer: `<file name>\n<sha256 hex>\n`.
fn signed_text(name: &str, digest: &[u8; 32]) -> String {
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("{name}\n{hex}\n")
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

    /// A throwaway key, not the release key: `openssl ecparam -name prime256v1 -genkey`, then
    /// `openssl dgst -sha256 -sign` over `TEST_MESSAGE`.
    const TEST_PUBLIC_KEY: [u8; 64] = [
        0xed, 0x46, 0x69, 0x59, 0xcb, 0x5c, 0xde, 0x16, 0x37, 0x8e, 0x36, 0x58, 0x70, 0x8b, 0x93,
        0x09, 0x8f, 0xaf, 0x85, 0x47, 0x8b, 0x50, 0x29, 0xfb, 0x0e, 0xdb, 0xc2, 0x74, 0x55, 0xa7,
        0xd8, 0xaf, 0x33, 0x94, 0xa8, 0x54, 0x98, 0xeb, 0xdd, 0x08, 0xc3, 0x86, 0x5e, 0x5e, 0x52,
        0x84, 0x37, 0x15, 0xdc, 0xf4, 0x7c, 0x75, 0x68, 0xea, 0x72, 0xd8, 0xa0, 0xc9, 0x98, 0x18,
        0xfa, 0x71, 0xa0, 0x9a,
    ];
    const TEST_MESSAGE: &[u8] = b"Snowfall signature test";
    const TEST_SIGNATURE: &[u8] = &[
        0x30, 0x46, 0x02, 0x21, 0x00, 0x9d, 0x00, 0x26, 0x5e, 0xc0, 0x7c, 0x57, 0x1f, 0x17, 0xf2,
        0x13, 0x95, 0xe5, 0x72, 0xa3, 0xd8, 0x44, 0x26, 0x65, 0xd1, 0x02, 0xc3, 0x27, 0x79, 0xba,
        0x69, 0x53, 0xce, 0x7b, 0x47, 0x8d, 0x6c, 0x02, 0x21, 0x00, 0xc2, 0xc8, 0x44, 0x74, 0x4d,
        0x11, 0x25, 0x55, 0xd7, 0x79, 0xe3, 0x02, 0xa2, 0x0d, 0x9a, 0x53, 0xa6, 0x4c, 0xc0, 0x9a,
        0x31, 0x5d, 0xf1, 0x37, 0x44, 0x6b, 0x88, 0x59, 0x0f, 0xdb, 0xb0, 0x41,
    ];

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

    #[test]
    fn the_signed_text_names_the_file_and_its_hash() {
        let digest = sha256(b"abc").unwrap();
        assert_eq!(
            signed_text("snowfall-v0.1.5-windows-x64-setup.exe", &digest),
            "snowfall-v0.1.5-windows-x64-setup.exe\n\
             ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n"
        );
    }

    /// The release workflow refuses to sign with a key whose public half is not the one built in here.
    #[test]
    fn the_release_workflow_expects_this_public_key() {
        let workflow = include_str!("../../../.github/workflows/release.yml");
        let hex: String = UPDATE_PUBLIC_KEY
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert!(workflow.contains(&format!("UPDATE_PUBLIC_KEY_HEX: {hex}")));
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

    #[test]
    fn only_plain_release_tags_go_into_urls() {
        assert!(is_safe_tag("v0.1.5"));
        assert!(is_safe_tag("v0.1.5-pr.1"));
        assert!(!is_safe_tag("0.1.5"));
        assert!(!is_safe_tag("v0.1.5/../x"));
        assert!(!is_safe_tag("v0.1.5+build"));
    }
}
