//! Waiting for the display's refresh with a CVDisplayLink: Core Video calls back on its own thread at each refresh
//! of the active displays, and the frame loop waits for the next call.
//!
//! CVDisplayLink is deprecated from macOS 15 in favour of `NSScreen.displayLink`, which only exists from macOS 14;
//! Snowfall supports macOS 11, and CVDisplayLink still works on the current releases.
#![allow(deprecated)]

use objc2_core_foundation::CFRetained;
use objc2_core_video::{kCVReturnSuccess, CVDisplayLink, CVOptionFlags, CVReturn, CVTimeStamp};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// The longest wait for a refresh before giving up on it for this frame.
const TIMEOUT: Duration = Duration::from_millis(50);

/// Counts refreshes; shared with the Core Video thread.
#[derive(Default)]
struct Refreshes {
    count: Mutex<u64>,
    ticked: Condvar,
}

pub struct DisplayLink {
    link: CFRetained<CVDisplayLink>,
    /// Kept alive for as long as the link calls back with a pointer to it.
    refreshes: Arc<Refreshes>,
    seen: u64,
}

unsafe extern "C-unwind" fn on_refresh(
    _link: NonNull<CVDisplayLink>,
    _now: NonNull<CVTimeStamp>,
    _output_time: NonNull<CVTimeStamp>,
    _flags_in: CVOptionFlags,
    _flags_out: NonNull<CVOptionFlags>,
    context: *mut c_void,
) -> CVReturn {
    // SAFETY: `context` is the `Refreshes` the `DisplayLink` keeps alive until it has stopped the link.
    let refreshes = unsafe { &*(context as *const Refreshes) };
    if let Ok(mut count) = refreshes.count.lock() {
        *count += 1;
    }
    refreshes.ticked.notify_all();
    kCVReturnSuccess
}

impl DisplayLink {
    /// A running display link, or `None` if Core Video cannot make one (frames are then paced by sleeping).
    pub fn new() -> Option<Self> {
        let mut raw: *mut CVDisplayLink = std::ptr::null_mut();
        // SAFETY: `raw` is a valid place for the new link.
        let status =
            unsafe { CVDisplayLink::create_with_active_cg_displays(NonNull::from(&mut raw)) };
        if status != kCVReturnSuccess {
            return None;
        }
        // SAFETY: a link Core Video just created for us, which we own ("Create" rule).
        let link = unsafe { CFRetained::from_raw(NonNull::new(raw)?) };
        let refreshes = Arc::new(Refreshes::default());
        // SAFETY: the callback only reads `Refreshes` through the pointer, which outlives the running link.
        let status = unsafe {
            link.set_output_callback(Some(on_refresh), Arc::as_ptr(&refreshes) as *mut c_void)
        };
        if status != kCVReturnSuccess || link.start() != kCVReturnSuccess {
            return None;
        }
        Some(Self {
            link,
            refreshes,
            seen: 0,
        })
    }

    /// Waits for the next refresh after the last one waited for. Returns `false` if none came in time.
    pub fn wait(&mut self) -> bool {
        let Ok(count) = self.refreshes.count.lock() else {
            return false;
        };
        let seen = self.seen;
        let Ok((count, _)) = self
            .refreshes
            .ticked
            .wait_timeout_while(count, TIMEOUT, |count| *count <= seen)
        else {
            return false;
        };
        let fresh = *count > seen;
        self.seen = *count;
        fresh
    }
}

impl Drop for DisplayLink {
    fn drop(&mut self) {
        // Stopped before `refreshes` goes away: the callback is not called after CVDisplayLinkStop returns.
        let _ = self.link.stop();
    }
}
