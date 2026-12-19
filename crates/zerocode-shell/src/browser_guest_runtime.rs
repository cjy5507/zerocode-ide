//! Guest script policy, shared by the window and the native compatibility probe.

/// The observation ring, planted in every browser pane at document start —
/// after the guest cloak (docs/design/
/// browser-door-for-agents.md §2.1). One file, pure JS, no IPC: the page only
/// writes three bounded rings in the shared guest state slot, and Rust reads
/// them by polling `take` over the same eval callback the menu road uses
/// (`browser_menu_take`). The script guards itself to the main frame and to a
/// single planting; wry re-runs it on every top-level navigation, which is
/// exactly when a fresh document needs a fresh ring.
#[cfg(not(target_os = "macos"))]
pub(super) const BROWSER_CLOAK_JS: &str = include_str!("../../../ui/browser-cloak.js");
pub(super) const BROWSER_RING_JS: &str = include_str!("../../../ui/browser-ring.js");

/// The only guest document-start scripts, in execution order, planted by the
/// wry pane's builder; these are never WINDOW_PARTS or assets loaded by the
/// main UI. The CEF pane plants the ring alone.
#[cfg(not(target_os = "macos"))]
pub(super) const BROWSER_GUEST_SCRIPTS: &[&str] = &[BROWSER_CLOAK_JS, BROWSER_RING_JS];

/// One name for the guest's non-enumerable ring/menu slot. Templates and the
/// JS harness both read this file; no brand-specific globals reach the page.
pub(super) const BROWSER_GUEST_KEY: &str = include_str!("../../../ui/browser-guest-key.txt");

pub(super) fn browser_guest_script(source: &str) -> String {
    source.replace("__GUEST_STATE__", BROWSER_GUEST_KEY.trim())
}
