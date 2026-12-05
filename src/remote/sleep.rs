//! Prevent macOS idle system sleep (and App Nap) while the mobile remote bridge
//! is active, while still allowing the display to dim/sleep to save power.
//!
//! Uses `NSProcessInfo` activity assertions rather than a `caffeinate` subprocess
//! so there is no external child lifecycle to leak.

#[cfg(target_os = "macos")]
pub struct SleepAssertion {
    token:
        objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>,
}

#[cfg(not(target_os = "macos"))]
pub struct SleepAssertion;

// The NSObjectProtocol activity token is only passed back to NSProcessInfo::endActivity
// on drop; NSProcessInfo's activity API is documented thread-safe.
#[cfg(target_os = "macos")]
unsafe impl Send for SleepAssertion {}
#[cfg(target_os = "macos")]
unsafe impl Sync for SleepAssertion {}

impl SleepAssertion {
    #[cfg(target_os = "macos")]
    pub fn acquire(reason: &str) -> Self {
        use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

        let info = NSProcessInfo::processInfo();
        let options = NSActivityOptions::IdleSystemSleepDisabled
            | NSActivityOptions::SuddenTerminationDisabled
            | NSActivityOptions::AutomaticTerminationDisabled;
        let reason = NSString::from_str(reason);
        let token = info.beginActivityWithOptions_reason(options, &reason);
        Self { token }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn acquire(_reason: &str) -> Self {
        Self
    }
}

#[cfg(target_os = "macos")]
impl Drop for SleepAssertion {
    fn drop(&mut self) {
        use objc2_foundation::NSProcessInfo;

        let info = NSProcessInfo::processInfo();
        unsafe {
            info.endActivity(&self.token);
        }
    }
}
