//! Keeping a window run for a test or a measurement out of the person's way.
//!
//! A program started from a shell that declared itself an accessory app was
//! still made the front process by LaunchServices as it finished launching —
//! 1.63 s holding the person's keyboard (11-28, an earlier measuring tool).
//! Declared `.prohibited` from the start, it never was. GPUI offers only
//! regular and accessory, and sets one itself as it launches (gpui-pre-macos
//! `platform.rs`: before the run loop for accessory, and again in
//! `did_finish_launching`). So for a test or a measurement, every activation
//! policy the app sets becomes `.prohibited` — GPUI's own calls included,
//! the first one before the run loop starts. Such an app cannot be activated
//! and never takes the keyboard. The window the shell opens for the person is
//! not touched: only `out_of_the_way` does this.

use gpui::Application;

/// An app whose activation policy is `.prohibited` from its first setting.
/// Its windows still open; asked to be shown, they are shown.
pub fn out_of_the_way() -> Application {
    hold_prohibited();
    windowing(gpui_platform::application())
}

/// On macOS the headless request sets nothing but the policy, and it sets it
/// before the run loop starts — which is when it is made `.prohibited`.
#[cfg(target_os = "macos")]
fn windowing(app: Application) -> Application {
    app.with_windowing(gpui::WindowingRequest::Headless)
}

/// Elsewhere headless means no windows at all (on Windows no DirectX, and
/// opening a window fails): the app stays windowed, its windows never shown.
#[cfg(not(target_os = "macos"))]
fn windowing(app: Application) -> Application {
    app
}

/// The app's activation policy as AppKit holds it now
/// (`NSApplicationActivationPolicy`: 0 regular, 1 accessory, 2 prohibited).
#[cfg(target_os = "macos")]
pub fn current() -> Option<isize> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    // SAFETY: reads the shared application's policy on the main thread. Called
    // only once GPUI's app runs, so the shared application is GPUI's own.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return None;
        }
        let policy: isize = msg_send![app, activationPolicy];
        Some(policy)
    }
}

#[cfg(not(target_os = "macos"))]
pub fn current() -> Option<isize> {
    None
}

#[cfg(target_os = "macos")]
fn hold_prohibited() {
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
    use objc2::sel;
    use std::sync::OnceLock;

    /// `NSApplicationActivationPolicyProhibited`.
    const PROHIBITED: isize = 2;
    type SetPolicy = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, isize) -> Bool;
    static ORIGINAL: OnceLock<Imp> = OnceLock::new();

    unsafe extern "C-unwind" fn always_prohibited(
        this: *mut AnyObject,
        sel: Sel,
        _: isize,
    ) -> Bool {
        let Some(original) = ORIGINAL.get() else {
            return Bool::NO;
        };
        // SAFETY: the implementation this replaced, called with its own
        // signature (`-[NSApplication setActivationPolicy:]`).
        unsafe {
            let original = std::mem::transmute::<Imp, SetPolicy>(*original);
            original(this, sel, PROHIBITED)
        }
    }

    let Some(method) = AnyClass::get(c"NSApplication")
        .and_then(|class| class.instance_method(sel!(setActivationPolicy:)))
    else {
        return;
    };
    if ORIGINAL.set(method.implementation()).is_err() {
        return;
    }
    // SAFETY: the replacement takes and returns what the method does; the
    // original is kept above before it is replaced, and the app is not
    // running yet, so nothing calls the method meanwhile.
    unsafe {
        method.set_implementation(std::mem::transmute::<SetPolicy, Imp>(always_prohibited));
    }
}

#[cfg(not(target_os = "macos"))]
fn hold_prohibited() {}
