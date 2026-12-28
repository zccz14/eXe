//! App-side callbacks for actions that require the host UI framework (such as
//! opening a URL through UIKit on iOS).
use std::ffi::{c_char, c_void, CString};
use std::sync::OnceLock;

use anyhow::{bail, Context, Result};

/// Host callback returning 1 on success and 0 on failure.
pub type OpenUrlFn = unsafe extern "C" fn(context: *mut c_void, url: *const c_char) -> i32;

struct Bridge {
    context: *mut c_void,
    open_url: Option<OpenUrlFn>,
}

// SAFETY: registered once during app startup before the runtime starts; the
// host guarantees `context` outlives the process and callbacks are thread-safe.
unsafe impl Send for Bridge {}
unsafe impl Sync for Bridge {}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();

pub fn register_bridge(context: *mut c_void, open_url: Option<OpenUrlFn>) {
    let _ = BRIDGE.set(Bridge { context, open_url });
}

pub fn open_url(url: &str) -> Result<bool> {
    let bridge = BRIDGE
        .get()
        .context("the platform bridge is not registered")?;
    let callback = bridge
        .open_url
        .context("opening URLs is not wired up in the app shell")?;
    let raw = CString::new(url).context("the URL contains a null byte")?;
    // SAFETY: callback and context come from the host shell and outlive the process.
    let result = unsafe { callback(bridge.context, raw.as_ptr()) };
    match result {
        1 => Ok(true),
        0 => Ok(false),
        other => bail!("the app shell returned an unexpected result: {other}"),
    }
}
