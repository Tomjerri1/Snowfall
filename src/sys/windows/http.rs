//! Minimal blocking HTTPS GET on top of WinHTTP. Redirects are followed (HTTPS to HTTPS only), as GitHub's
//! release downloads need.

use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
    WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE,
};

/// The most an API response may hold: the latest-release JSON is tens of KB. The same as on Linux and macOS.
const MAX_RESPONSE: usize = 1 << 20;
/// The most a download may hold: release installers are a few MB, so anything far larger is refused before it
/// fills memory.
const MAX_DOWNLOAD: usize = 64 << 20;

/// GETs an API response, refusing anything over 1 MB or taking over 10 s.
pub fn http_get(host: &str, path: &str) -> Result<String, String> {
    let limits = Limits {
        receive_ms: 5000,
        max_bytes: MAX_RESPONSE,
        total: Duration::from_secs(10),
    };
    let body = unsafe { get(host, path, "application/vnd.github+json", limits) }?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Downloads a file (a release asset) whole, refusing anything over 64 MB or taking over 5 minutes.
pub fn http_download(host: &str, path: &str) -> Result<Vec<u8>, String> {
    let limits = Limits {
        receive_ms: 30000,
        max_bytes: MAX_DOWNLOAD,
        total: Duration::from_secs(300),
    };
    unsafe { get(host, path, "application/octet-stream", limits) }
}

/// How far a request may go.
struct Limits {
    /// Bounds each wait for data, not the whole transfer.
    receive_ms: i32,
    /// The most the body may hold.
    max_bytes: usize,
    /// Bounds the whole body's transfer, which WinHTTP's own timeouts do not: a server that sends a byte now and
    /// then would otherwise keep a download going for hours. Checked between reads, so a transfer ends at most one
    /// `receive_ms` past it (connecting, sending and the headers have their own 5 s timeouts). A body that has
    /// arrived whole is kept even if the end of it is reported late: the limit is there to stop a stalled
    /// transfer, not to throw away a finished one.
    total: Duration,
}

/// A WinHTTP session with Snowfall's timeouts. They are set before any connection or request handle exists: a handle
/// takes its parent's timeouts when it is created, and later changes to the session do not reach it.
unsafe fn open_session(receive_ms: i32) -> *mut std::ffi::c_void {
    let h_session = WinHttpOpen(
        windows::core::w!("Snowfall-update-check"),
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        PCWSTR::null(),
        PCWSTR::null(),
        0,
    );
    if !h_session.is_null() {
        let _ = WinHttpSetTimeouts(h_session, 5000, 5000, 5000, receive_ms);
    }
    h_session
}

unsafe fn get(host: &str, path: &str, accept: &str, limits: Limits) -> Result<Vec<u8>, String> {
    let host_w = encode_wide(host);
    let path_w = encode_wide(path);
    let deadline = Instant::now() + limits.total;
    let h_session = open_session(limits.receive_ms);
    if h_session.is_null() {
        return Err("WinHttpOpen failed".to_string());
    }

    let mut h_connect = std::ptr::null_mut();
    let mut h_request = std::ptr::null_mut();

    let body_res = (|| -> Result<Vec<u8>, String> {
        h_connect = WinHttpConnect(h_session, PCWSTR(host_w.as_ptr()), 443, 0);
        if h_connect.is_null() {
            return Err("WinHttpConnect failed".to_string());
        }

        h_request = WinHttpOpenRequest(
            h_connect,
            windows::core::w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if h_request.is_null() {
            return Err("WinHttpOpenRequest failed".to_string());
        }

        let headers = encode_wide(&format!(
            "Accept: {accept}\r\nUser-Agent: Snowfall-update-check"
        ));
        WinHttpAddRequestHeaders(
            h_request,
            &headers,
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        )
        .map_err(|e| format!("WinHttpAddRequestHeaders failed: {}", e))?;

        WinHttpSendRequest(h_request, None, None, 0, 0, 0)
            .map_err(|e| format!("WinHttpSendRequest failed: {}", e))?;

        WinHttpReceiveResponse(h_request, std::ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse failed: {}", e))?;

        let mut status_code: u32 = 0;
        let mut status_size = std::mem::size_of::<u32>() as u32;
        let mut index = 0;
        WinHttpQueryHeaders(
            h_request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            windows::core::PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut std::ffi::c_void),
            &mut status_size,
            &mut index,
        )
        .map_err(|e| format!("WinHttpQueryHeaders failed: {}", e))?;

        if status_code != 200 {
            return Err(format!("HTTP status: {}", status_code));
        }

        read_body(
            |buffer| {
                let mut bytes_read = 0u32;
                WinHttpReadData(
                    h_request,
                    buffer.as_mut_ptr() as *mut std::ffi::c_void,
                    buffer.len() as u32,
                    &mut bytes_read,
                )
                .map_err(|e| format!("WinHttpReadData failed: {}", e))?;
                Ok(bytes_read as usize)
            },
            limits.max_bytes,
            deadline,
        )
    })();

    if !h_request.is_null() {
        let _ = WinHttpCloseHandle(h_request);
    }
    if !h_connect.is_null() {
        let _ = WinHttpCloseHandle(h_connect);
    }
    if !h_session.is_null() {
        let _ = WinHttpCloseHandle(h_session);
    }

    body_res
}

/// Reads a body with `read` (which fills the buffer it is given and returns how much, 0 at the end) until the end,
/// refusing more than `max_bytes` or going on past `deadline`.
fn read_body(
    mut read: impl FnMut(&mut [u8]) -> Result<usize, String>,
    max_bytes: usize,
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    let mut buffer = [0u8; 65536];
    loop {
        let n = read(&mut buffer)?;
        if n == 0 {
            return Ok(body);
        }
        body.extend_from_slice(&buffer[..n]);
        if body.len() > max_bytes {
            return Err("response too large".to_string());
        }
        if Instant::now() > deadline {
            return Err("download took too long".to_string());
        }
    }
}

fn encode_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Networking::WinHttp::{
        WinHttpQueryOption, WINHTTP_OPTION_CONNECT_TIMEOUT, WINHTTP_OPTION_RECEIVE_TIMEOUT,
    };

    unsafe fn option(handle: *mut std::ffi::c_void, option: u32) -> u32 {
        let mut value = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        WinHttpQueryOption(
            handle,
            option,
            Some(&mut value as *mut u32 as *mut std::ffi::c_void),
            &mut size,
        )
        .unwrap();
        value
    }

    #[test]
    fn a_body_is_cut_off_at_its_size_limit_and_its_deadline() {
        let later = Instant::now() + Duration::from_secs(60);
        // In pieces up to the end.
        let mut pieces = vec![b"lo".to_vec(), b"hel".to_vec()];
        let reader = |buf: &mut [u8]| {
            Ok(pieces.pop().map_or(0, |p| {
                buf[..p.len()].copy_from_slice(&p);
                p.len()
            }))
        };
        assert_eq!(read_body(reader, 5, later).unwrap(), b"hello");
        // Endless data stops at the size limit.
        let endless = |buf: &mut [u8]| Ok(buf.len());
        assert!(read_body(endless, 1 << 20, later).is_err());
        // A slow trickle stops at the deadline, however small it stays.
        let trickle = |buf: &mut [u8]| {
            std::thread::sleep(Duration::from_millis(20));
            buf[0] = b'x';
            Ok(1)
        };
        let soon = Instant::now() + Duration::from_millis(100);
        assert_eq!(
            read_body(trickle, 1 << 20, soon).unwrap_err(),
            "download took too long"
        );
        // A failed read is passed on.
        assert!(read_body(|_: &mut [u8]| Err("broken".to_string()), 5, later).is_err());
    }

    /// Opening a request sends nothing, so this needs no network.
    #[test]
    fn requests_get_the_session_timeouts() {
        unsafe {
            let session = open_session(1234);
            assert!(!session.is_null());
            let host = encode_wide("example.com");
            let connect = WinHttpConnect(session, PCWSTR(host.as_ptr()), 443, 0);
            let request = WinHttpOpenRequest(
                connect,
                windows::core::w!("GET"),
                windows::core::w!("/"),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            );
            assert!(!request.is_null());
            assert_eq!(option(request, WINHTTP_OPTION_RECEIVE_TIMEOUT), 1234);
            assert_eq!(option(request, WINHTTP_OPTION_CONNECT_TIMEOUT), 5000);
            let _ = WinHttpCloseHandle(request);
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
        }
    }
}
