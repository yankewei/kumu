//! Puts the keyboard back on GPUI's own view after a native child view took it.
//!
//! GPUI makes its view the window's first responder only when the window is
//! created (and again after a full-screen style change). A hosted `WKWebView`
//! takes that role as soon as it is clicked - the artifact reading sheet
//! embeds one. When the web view is hidden or torn down, AppKit moves the
//! keyboard back to the *window*, not to GPUI's view, and nothing moves it
//! from there: the app's key handling lives on GPUI's view, so typing - IME
//! composition included - reaches no one, and clicking a pane cannot help.
//!
//! Re-making GPUI's view first responder whenever the terminal takes the
//! keyboard puts the keys back where they belong.

/// Makes GPUI's view the window's first responder.
///
/// Called whenever the terminal takes the keyboard, so clicking a pane also
/// repairs a first responder that a native child view left behind.
#[cfg(target_os = "macos")]
pub(crate) fn restore_first_responder(window: &gpui::Window) {
    use objc2_app_kit::{NSResponder, NSView};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    // `gpui::Window` has an inherent `window_handle` (its own handle), so the
    // AppKit view comes from the trait explicitly.
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: the handle is the live view GPUI put in this window, read on the
    // AppKit main thread while GPUI updates the window.
    let view = unsafe { &*handle.ns_view.as_ptr().cast::<NSView>() };
    let Some(native_window) = view.window() else {
        return;
    };
    let responder: &NSResponder = view;
    // Making the current first responder first again is a no-op, so a window
    // that never lost it pays nothing for this.
    native_window.makeFirstResponder(Some(responder));
}

/// Nothing to repair off macOS: only AppKit delivers keys through a responder.
#[cfg(not(target_os = "macos"))]
pub(crate) fn restore_first_responder(_window: &gpui::Window) {}
