//! Platform-specific window tweaks for the floating overlay.

/// macOS: full-screen apps live in their own Space. `alwaysOnTop` +
/// `visibleOnAllWorkspaces` (set in tauri.conf.json) aren't enough on their own;
/// the window also needs `FullScreenAuxiliary` to appear over a full-screen app.
#[cfg(target_os = "macos")]
pub fn float_over_fullscreen(window: &tauri::WebviewWindow) {
    use objc2_app_kit::{NSWindow, NSWindowCollectionBehavior};
    let Ok(ptr) = window.ns_window() else { return };
    // SAFETY: Tauri hands us a valid NSWindow pointer; this runs on the main
    // thread during setup.
    let ns_window: &NSWindow = unsafe { &*(ptr as *const NSWindow) };
    let behavior = ns_window.collectionBehavior()
        | NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::FullScreenAuxiliary;
    ns_window.setCollectionBehavior(behavior);
}

#[cfg(not(target_os = "macos"))]
pub fn float_over_fullscreen(_window: &tauri::WebviewWindow) {
    // Windows: `alwaysOnTop` (WS_EX_TOPMOST) already floats over borderless
    // full-screen apps. Nothing extra needed.
}
