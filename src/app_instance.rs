//! One Kumu per user, unless asked for more.
//!
//! macOS keeps a single instance only when the app is opened through Launch
//! Services. Kumu is reachable other ways — the CLI symlink execs the same
//! binary, a debug build lives outside any bundle, `open -n` exists, and an
//! update hands over from one process to the next — and every one of them can
//! start a full window. Per-instance sockets make that safe; this guard makes
//! it rare for the shipped app: a second launch raises the running window and
//! exits instead of adding another Kumu.
//!
//! Debug builds skip the guard so `cargo run` can sit next to the released app.
//! `KUMU_ALLOW_MULTI=1` allows another instance in any build;
//! `KUMU_SINGLE_INSTANCE=1` enforces the guard in a debug build.

use crate::control;

/// The running instance a second launch should raise, if the policy wants one.
pub fn already_running() -> Option<u32> {
    if !enforce() {
        return None;
    }
    control::live_instances()
        .into_iter()
        .find(|instance| instance.pid != std::process::id())
        .map(|instance| instance.pid)
}

fn enforce() -> bool {
    if std::env::var("KUMU_ALLOW_MULTI").as_deref() == Ok("1") {
        return false;
    }
    std::env::var("KUMU_SINGLE_INSTANCE").as_deref() == Ok("1") || !cfg!(debug_assertions)
}

/// Bring the window of `pid` forward. Returns false when the system has no such
/// application, for example because it exited between the scan and this call.
#[cfg(target_os = "macos")]
pub fn activate(pid: u32) -> bool {
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};

    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
        return false;
    };
    app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows)
}

#[cfg(not(target_os = "macos"))]
pub fn activate(_pid: u32) -> bool {
    false
}
