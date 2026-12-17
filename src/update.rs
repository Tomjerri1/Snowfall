use crate::app::AppState;
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub fn parse_version(s: &str) -> Option<(u64, u64, u64, bool)> {
    let s = s.trim();
    let s = if let Some(stripped) = s.strip_prefix('v').or_else(|| s.strip_prefix('V')) {
        stripped
    } else {
        s
    };
    let s = s.split('+').next().unwrap_or(s);

    let (version_part, is_prerelease) = if let Some(idx) = s.find('-') {
        let v = &s[..idx];
        let suf = &s[idx + 1..];
        if suf.is_empty() {
            return None;
        }
        (v, true)
    } else {
        (s, false)
    };

    if version_part.contains(' ') {
        return None;
    }

    let parts: Vec<&str> = version_part.split('.').collect();
    if parts.len() != 3 {
        return None;
    }

    for part in &parts {
        if part.is_empty() {
            return None;
        }
        if part.starts_with('0') && part.len() > 1 {
            return None;
        }
        if !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
    }

    let major = parts[0].parse::<u64>().ok()?;
    let minor = parts[1].parse::<u64>().ok()?;
    let patch = parts[2].parse::<u64>().ok()?;

    Some((major, minor, patch, is_prerelease))
}

pub fn is_newer(current: &str, latest: &str) -> bool {
    let (curr_maj, curr_min, curr_pat, curr_pre) = match parse_version(current) {
        Some(v) => v,
        None => return false,
    };
    let (latest_maj, latest_min, latest_pat, latest_pre) = match parse_version(latest) {
        Some(v) => v,
        None => return false,
    };

    if latest_maj != curr_maj {
        return latest_maj > curr_maj;
    }
    if latest_min != curr_min {
        return latest_min > curr_min;
    }
    if latest_pat != curr_pat {
        return latest_pat > curr_pat;
    }

    curr_pre && !latest_pre
}

pub fn extract_tag_name(json: &str) -> Option<String> {
    let key = "\"tag_name\"";
    let mut search_idx = 0;
    while let Some(pos) = json[search_idx..].find(key) {
        let mut idx = search_idx + pos + key.len();
        while idx < json.len() && json.as_bytes()[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx < json.len() && json.as_bytes()[idx] == b':' {
            idx += 1;
            while idx < json.len() && json.as_bytes()[idx].is_ascii_whitespace() {
                idx += 1;
            }
            if idx < json.len() && json.as_bytes()[idx] == b'"' {
                idx += 1;
                let mut escaped = false;
                let mut val = String::new();
                while idx < json.len() {
                    let b = json.as_bytes()[idx];
                    if escaped {
                        val.push(b as char);
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        return Some(val);
                    } else {
                        val.push(b as char);
                    }
                    idx += 1;
                }
            }
        }
        search_idx += pos + key.len();
    }
    None
}

const LATEST_RELEASE_HOST: &str = "api.github.com";
const LATEST_RELEASE_PATH: &str = "/repos/Tomjerri1/Snowfall/releases/latest";

/// Fetches the tag of the latest GitHub release through the platform HTTP client.
pub fn fetch_latest_tag() -> Result<String, String> {
    let body = crate::sys::http_get(LATEST_RELEASE_HOST, LATEST_RELEASE_PATH)?;
    extract_tag_name(&body).ok_or_else(|| "tag not found".to_string())
}

/// The public key (P-256 point, X then Y) that release downloads are signed with. The release workflow signs, with
/// the private half kept in the repository's secrets, `signed_text` of each file the updater may install; it refuses
/// a key whose public half is not this one (a test below checks the workflow names it).
pub const UPDATE_PUBLIC_KEY: [u8; 64] = [
    0xc3, 0x5a, 0x29, 0x9d, 0xb9, 0xc6, 0x7f, 0x08, 0xca, 0x66, 0xa3, 0xcf, 0x0a, 0x97, 0x13, 0xb9,
    0xe9, 0x15, 0x04, 0x34, 0x7c, 0xb9, 0x57, 0x40, 0x53, 0x9f, 0xa6, 0xef, 0x7c, 0x63, 0x57, 0x64,
    0x69, 0x26, 0xd0, 0xb8, 0xf7, 0xfb, 0x61, 0xa0, 0xee, 0x6d, 0xa7, 0x00, 0x64, 0xb7, 0x2f, 0xcd,
    0x37, 0x8b, 0x07, 0x8d, 0x66, 0x04, 0x79, 0x8d, 0x5c, 0x63, 0x10, 0xb8, 0x72, 0x3c, 0x55, 0x54,
];

/// What the release workflow signs for a downloadable file: `<file name>\n<sha256 hex>\n`. The name holds the
/// version, so an older signed file cannot pass for a newer release.
pub fn signed_text(name: &str, digest: &[u8; 32]) -> String {
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("{name}\n{hex}\n")
}

/// A release tag safe to put into a URL and a file name, such as `v0.1.5` or `v0.1.5-pr.1`.
pub fn is_safe_tag(tag: &str) -> bool {
    tag.starts_with('v')
        && tag.len() <= 32
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// Whether `signature` (DER, as `openssl dgst -sha256 -sign` writes it) is `public_key`'s ECDSA P-256 signature of
/// `message` (hashed with SHA-256).
#[cfg(any(unix, test))]
pub fn verify_p256(message: &[u8], signature: &[u8], public_key: &[u8; 64]) -> bool {
    use p256::ecdsa::signature::Verifier;
    use p256::ecdsa::{Signature, VerifyingKey};
    let mut sec1 = [0u8; 65];
    sec1[0] = 0x04; // uncompressed point
    sec1[1..].copy_from_slice(public_key);
    let (Ok(key), Ok(signature)) = (
        VerifyingKey::from_sec1_bytes(&sec1),
        Signature::from_der(signature),
    ) else {
        return false;
    };
    key.verify(message, &signature).is_ok()
}

#[cfg(any(unix, test))]
pub fn sha256(data: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    sha2::Sha256::digest(data).into()
}

/// `AppState::update_state` values. No check has run yet, or the last outcome was cleared.
pub const STATE_IDLE: usize = 0;
pub const STATE_CHECKING: usize = 1;
pub const STATE_UP_TO_DATE: usize = 2;
pub const STATE_AVAILABLE: usize = 3;
pub const STATE_FAILED: usize = 4;
/// Windows: the new installer is being downloaded.
pub const STATE_DOWNLOADING: usize = 5;
/// Windows: downloading or starting the new installer failed.
pub const STATE_UPDATE_FAILED: usize = 6;
/// Linux (Debian package): the new package was handed to the system's software installer; finishing there and
/// restarting Snowfall completes the update.
#[cfg_attr(windows, allow(dead_code))]
pub const STATE_INSTALLER_OPENED: usize = 7;

/// Set for the copy started after an in-place update (Linux, macOS): it waits for the old one to let go of the
/// instance lock instead of quitting as a second copy.
pub const RELAUNCHED_ENV: &str = "SNOWFALL_RELAUNCHED";

/// Checks for a newer release on a background thread and records the outcome in `state.update_state`
/// (and the new tag in `state.update_tag`). `done` runs on that thread when the check has finished.
pub fn start_check(state: &Arc<AppState>, done: impl FnOnce() + Send + 'static) {
    state.update_state.store(STATE_CHECKING, Ordering::Release);
    let state = state.clone();
    std::thread::spawn(move || {
        let outcome = match fetch_latest_tag() {
            Ok(tag) if parse_version(&tag).is_some() => {
                if is_newer(env!("CARGO_PKG_VERSION"), &tag) {
                    if let Ok(mut lock) = state.update_tag.lock() {
                        *lock = tag;
                    }
                    STATE_AVAILABLE
                } else {
                    STATE_UP_TO_DATE
                }
            }
            _ => STATE_FAILED,
        };
        state.update_state.store(outcome, Ordering::Release);
        done();
    });
}

/// A throwaway key and a signature made with it (`openssl ecparam -name prime256v1 -genkey`, then
/// `openssl dgst -sha256 -sign` over `TEST_MESSAGE`), for tests of both signature checks. Not the release key.
#[cfg(test)]
pub mod test_vectors {
    pub const TEST_PUBLIC_KEY: [u8; 64] = [
        0xed, 0x46, 0x69, 0x59, 0xcb, 0x5c, 0xde, 0x16, 0x37, 0x8e, 0x36, 0x58, 0x70, 0x8b, 0x93,
        0x09, 0x8f, 0xaf, 0x85, 0x47, 0x8b, 0x50, 0x29, 0xfb, 0x0e, 0xdb, 0xc2, 0x74, 0x55, 0xa7,
        0xd8, 0xaf, 0x33, 0x94, 0xa8, 0x54, 0x98, 0xeb, 0xdd, 0x08, 0xc3, 0x86, 0x5e, 0x5e, 0x52,
        0x84, 0x37, 0x15, 0xdc, 0xf4, 0x7c, 0x75, 0x68, 0xea, 0x72, 0xd8, 0xa0, 0xc9, 0x98, 0x18,
        0xfa, 0x71, 0xa0, 0x9a,
    ];
    pub const TEST_MESSAGE: &[u8] = b"Snowfall signature test";
    /// Its `s` is in the upper half of the group order, as openssl often makes it.
    pub const TEST_SIGNATURE: &[u8] = &[
        0x30, 0x46, 0x02, 0x21, 0x00, 0x9d, 0x00, 0x26, 0x5e, 0xc0, 0x7c, 0x57, 0x1f, 0x17, 0xf2,
        0x13, 0x95, 0xe5, 0x72, 0xa3, 0xd8, 0x44, 0x26, 0x65, 0xd1, 0x02, 0xc3, 0x27, 0x79, 0xba,
        0x69, 0x53, 0xce, 0x7b, 0x47, 0x8d, 0x6c, 0x02, 0x21, 0x00, 0xc2, 0xc8, 0x44, 0x74, 0x4d,
        0x11, 0x25, 0x55, 0xd7, 0x79, 0xe3, 0x02, 0xa2, 0x0d, 0x9a, 0x53, 0xa6, 0x4c, 0xc0, 0x9a,
        0x31, 0x5d, 0xf1, 0x37, 0x44, 0x6b, 0x88, 0x59, 0x0f, 0xdb, 0xb0, 0x41,
    ];
}

#[cfg(test)]
mod tests {
    use super::test_vectors::*;
    use super::*;

    #[test]
    fn p256_accepts_only_a_good_signature() {
        assert!(verify_p256(TEST_MESSAGE, TEST_SIGNATURE, &TEST_PUBLIC_KEY));
        assert!(!verify_p256(
            b"Snowfall signature tesT",
            TEST_SIGNATURE,
            &TEST_PUBLIC_KEY
        ));
        assert!(!verify_p256(
            TEST_MESSAGE,
            TEST_SIGNATURE,
            &UPDATE_PUBLIC_KEY
        ));
        let mut tampered = TEST_SIGNATURE.to_vec();
        tampered[10] ^= 1;
        assert!(!verify_p256(TEST_MESSAGE, &tampered, &TEST_PUBLIC_KEY));
        assert!(!verify_p256(TEST_MESSAGE, &[], &TEST_PUBLIC_KEY));
    }

    #[test]
    fn the_signed_text_names_the_file_and_its_hash() {
        assert_eq!(
            signed_text("snowfall-v0.1.5-windows-x64-setup.exe", &sha256(b"abc")),
            "snowfall-v0.1.5-windows-x64-setup.exe\n\
             ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n"
        );
    }

    /// The release workflow refuses to sign with a key whose public half is not the one built in here.
    #[test]
    fn the_release_workflow_expects_this_public_key() {
        let workflow = include_str!("../.github/workflows/release.yml");
        let hex: String = UPDATE_PUBLIC_KEY
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert!(workflow.contains(&format!("UPDATE_PUBLIC_KEY_HEX: {hex}")));
    }

    #[test]
    fn only_plain_release_tags_go_into_urls() {
        assert!(is_safe_tag("v0.1.5"));
        assert!(is_safe_tag("v0.1.5-pr.1"));
        assert!(!is_safe_tag("0.1.5"));
        assert!(!is_safe_tag("v0.1.5/../x"));
        assert!(!is_safe_tag("v0.1.5+build"));
    }

    #[test]
    fn test_parse_version() {
        let v1 = parse_version("v0.1.2");
        assert!(v1 == Some((0, 1, 2, false)));

        let v2 = parse_version("0.1.2-beta.1");
        assert!(v2 == Some((0, 1, 2, true)));

        let v3 = parse_version("abc");
        assert!(v3.is_none());
    }

    #[test]
    fn test_is_newer() {
        assert!(is_newer("0.1.1", "v0.1.2"));
        assert!(!is_newer("0.1.2", "0.1.2"));
        assert!(is_newer("0.1.2-beta.1", "0.1.2"));
        assert!(!is_newer("0.1.3", "0.1.2"));
        assert!(is_newer("0.1.9", "0.1.10"));
    }

    #[test]
    fn test_extract_tag_name() {
        let json1 = r#"{"url":"x","tag_name": "v0.1.2","name":"n"}"#;
        assert!(extract_tag_name(json1) == Some("v0.1.2".to_string()));

        let json2 = "{}";
        assert!(extract_tag_name(json2).is_none());
    }

    #[test]
    fn test_build_metadata_and_bad_tags() {
        assert!(parse_version("v0.1.2+build.1") == Some((0, 1, 2, false)));
        assert!(parse_version("0.1.2-pr.1+build-5") == Some((0, 1, 2, true)));
        assert!(parse_version("release-0.1.2").is_none());
        assert!(is_newer("0.1.1", "v0.1.2+build.1"));
    }
}
