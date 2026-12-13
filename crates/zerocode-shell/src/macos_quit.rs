//! Ask before Tao's `applicationWillTerminate:` makes an exit irreversible.

use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Imp, NSObjectProtocol as _, Sel};
use objc2::{MainThreadMarker, ffi, sel};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply as Reply};

static HOLD_QUIT: OnceLock<Box<dyn Fn() -> bool + Send + Sync>> = OnceLock::new();

extern "C-unwind" fn should_terminate(_: *mut AnyObject, _: Sel, _: *mut AnyObject) -> Reply {
    // Never spin AppKit's modal termination loop waiting for the webview.
    // The approved request exits via Tauri, not a recursive `terminate:`.
    // If installation stopped before registration, preserve the original
    // behavior rather than leaving behind a callback that blocks every Quit.
    match std::panic::catch_unwind(|| HOLD_QUIT.get().is_some_and(|hold| hold())) {
        Ok(false) => Reply::TerminateNow,
        _ => Reply::TerminateCancel,
    }
}

/// Called after Tao creates the application and before it starts the event loop.
pub(crate) fn install(hold: impl Fn() -> bool + Send + Sync + 'static) -> Result<(), &'static str> {
    let main = MainThreadMarker::new().ok_or("Quit guard must run on the main thread")?;
    let app = NSApplication::sharedApplication(main);
    let delegate = app.delegate().ok_or("Missing Tao application delegate")?;
    let object: &AnyObject = (*delegate).as_ref();
    let class = object.class();
    let selector = sel!(applicationShouldTerminate:);
    if class.name() != c"TaoAppDelegateParent"
        || delegate.respondsToSelector(selector)
        || class.instance_method(selector).is_some()
    {
        return Err("Unexpected Tao application delegate or existing Quit handler");
    }
    // SAFETY: Add only the missing optional delegate method. The ABI is
    // NSApplicationTerminateReply (NSUInteger on 64-bit macOS), self, _cmd,
    // NSApplication *. Neither object pointer escapes the callback.
    let added = unsafe {
        ffi::class_addMethod(
            std::ptr::from_ref(class).cast_mut(),
            selector,
            std::mem::transmute::<*const (), Imp>(should_terminate as *const ()),
            c"Q@:@".as_ptr(),
        )
    };
    if !added.as_bool() {
        return Err("Cannot add the Quit handler to the Tao application delegate");
    }
    // AppKit caches optional selectors at setDelegate:. Hold the weak
    // delegate strongly across the reset and put back the very same object.
    app.setDelegate(None);
    app.setDelegate(Some(&delegate));
    if !app.delegate().is_some_and(|current| {
        Retained::as_ptr(&current) == Retained::as_ptr(&delegate)
            && current.respondsToSelector(selector)
    }) {
        return Err("AppKit did not install the Quit handler");
    }
    // Do not retain the application handle on any failed installation.
    HOLD_QUIT
        .set(Box::new(hold))
        .map_err(|_| "Quit guard already installed")
}
