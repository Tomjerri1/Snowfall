//! HTTPS GET through the system `curl`, for Unix platforms that have no built-in HTTP client.
//!
//! Spawning `curl` (preinstalled on macOS and virtually every Linux desktop) avoids bundling a TLS stack
//! for a single update check request. Arguments are passed directly, never through a shell.

use std::io::Read;
use std::process::{Command, Stdio};

/// The most an API response may hold: the latest-release JSON is tens of KB.
const MAX_RESPONSE: u64 = 1024 * 1024;
/// The most a downloaded file may hold.
const MAX_DOWNLOAD: u64 = 64 * 1024 * 1024;

/// GETs an API response over HTTPS, following redirects only to HTTPS and refusing anything over 1 MB.
pub fn http_get(host: &str, path: &str) -> Result<String, String> {
    let url = format!("https://{}{}", host, path);
    let mut command = Command::new(super::system_tool("curl"));
    command
        .args([
            "--silent",
            "--show-error",
            "--fail",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-filesize",
            &MAX_RESPONSE.to_string(),
            "--max-time",
            "10",
            "--header",
            "Accept: application/vnd.github+json",
            "--user-agent",
            "Snowfall-update-check",
            "--",
            &url,
        ])
        .stdin(Stdio::null());
    let body = run_limited(&mut command, MAX_RESPONSE)?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Downloads a file (a release asset) whole over HTTPS, following redirects only to HTTPS and refusing anything
/// over 64 MB.
pub fn http_download(url: &str) -> Result<Vec<u8>, String> {
    let mut command = Command::new(super::system_tool("curl"));
    command
        .args([
            "--silent",
            "--show-error",
            "--fail",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-filesize",
            &MAX_DOWNLOAD.to_string(),
            "--max-time",
            "300",
            "--header",
            "Accept: application/octet-stream",
            "--user-agent",
            "Snowfall-update-check",
            "--",
            url,
        ])
        .stdin(Stdio::null());
    run_limited(&mut command, MAX_DOWNLOAD)
}

/// Runs curl and returns what it wrote, refusing more than `limit` bytes. `--max-filesize` does that only when the
/// size is known in advance, and before curl 8.4.0 not at all for a chunked response, so the output is cut off here
/// too: past the limit curl is killed and reaped.
fn run_limited(command: &mut Command, limit: u64) -> Result<Vec<u8>, String> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to run curl: {}", e))?;
    let mut body = Vec::new();
    let read = child
        .stdout
        .take()
        .map(|out| out.take(limit + 1).read_to_end(&mut body));
    if body.len() as u64 > limit {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("response larger than {} bytes", limit));
    }
    let mut stderr = String::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }
    let status = child
        .wait()
        .map_err(|e| format!("failed to run curl: {}", e))?;
    if !status.success() {
        return Err(format!("curl failed: {}", stderr.trim()));
    }
    if let Some(Err(e)) = read {
        return Err(format!("failed to read curl's output: {}", e));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_past_the_limit_is_refused_and_the_process_ended() {
        // An endless stream with no announced size, as a chunked response is to older curl.
        let mut endless = Command::new("cat");
        endless.arg("/dev/zero").stdin(Stdio::null());
        assert!(run_limited(&mut endless, 4096).is_err());

        let mut small = Command::new("printf");
        small.arg("hello").stdin(Stdio::null());
        assert_eq!(run_limited(&mut small, 5).unwrap(), b"hello");

        let mut failing = Command::new("sh");
        failing
            .args(["-c", "echo nope >&2; exit 22"])
            .stdin(Stdio::null());
        assert_eq!(
            run_limited(&mut failing, 5).unwrap_err(),
            "curl failed: nope"
        );
    }
}
