//! Ask before Tao's `applicationWillTerminate:` makes an exit irreversible.

use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Imp, NSObjectProtocol as _, Sel};
use objc2::{MainThreadMarker, ffi, msg_send, sel};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply as Reply};
use objc2_foundation::{NSAppleEventDescriptor as Descriptor, NSAppleEventManager, NSData};

static HOLD_QUIT: OnceLock<Box<dyn Fn() -> bool + Send + Sync>> = OnceLock::new();

fn ends_session(event: &Descriptor) -> bool {
    // AERegistry.h: kAEQuitReason is a parameter of kAEQuitApplication,
    // not an attribute. Quit All (quia) does not end the login session.
    // SAFETY: objc2 gates these selectors on CoreServices. The class, ID,
    // keyword and descriptor type in NSAppleEventDescriptor.h are UInt32.
    // Only query an Apple event, and allow nil for both object getters.
    unsafe {
        let kind: u32 = msg_send![event, descriptorType];
        if kind.to_be_bytes() != *b"aevt" {
            return false;
        }
        let class: u32 = msg_send![event, eventClass];
        let id: u32 = msg_send![event, eventID];
        if class.to_be_bytes() != *b"aevt" || id.to_be_bytes() != *b"quit" {
            return false;
        }
        let reason: Option<Retained<Descriptor>> =
            msg_send![event, paramDescriptorForKeyword: u32::from_be_bytes(*b"why?")];
        let Some(reason) = reason else {
            return false;
        };
        // Foundation's scalar getters can coerce unrelated types and truncate
        // overlong payloads. Require exactly one four-byte code.
        let kind: u32 = msg_send![&*reason, descriptorType];
        if !matches!(&kind.to_be_bytes(), b"type" | b"enum" | b"long") {
            return false;
        }
        let data: Option<Retained<NSData>> = msg_send![&*reason, data];
        data.is_some_and(|data| data.length() == 4)
            && matches!(
                &reason.typeCodeValue().to_be_bytes(),
                b"rlgo" | b"rest" | b"shut"
            )
    }
}

fn termination_reply(event: Option<&Descriptor>, hold: impl FnOnce() -> bool) -> Reply {
    // Cancelling here cancels logout for every app. Let Tao deliver the
    // normal Exit (including saves) without starting a separate app Quit.
    if event.is_some_and(ends_session) || !hold() {
        Reply::TerminateNow
    } else {
        Reply::TerminateCancel
    }
}

extern "C-unwind" fn should_terminate(_: *mut AnyObject, _: Sel, _: *mut AnyObject) -> Reply {
    // Never spin AppKit's modal termination loop waiting for the webview.
    // The approved request exits via Tauri, not a recursive `terminate:`.
    // If installation stopped before registration, preserve the original
    // behavior rather than leaving behind a callback that blocks every Quit.
    std::panic::catch_unwind(|| {
        let manager = NSAppleEventManager::sharedAppleEventManager();
        // SAFETY: NSAppleEventManager.h forbids retaining currentAppleEvent.
        // Borrow its nullable descriptor only during this synchronous callback.
        let event = unsafe {
            let current: *const Descriptor = msg_send![&*manager, currentAppleEvent];
            current.as_ref()
        };
        termination_reply(event, || HOLD_QUIT.get().is_some_and(|hold| hold()))
    })
    .unwrap_or(Reply::TerminateCancel)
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

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::ClassType;

    fn event(class: &[u8; 4], id: &[u8; 4], reason: Option<&Descriptor>) -> Retained<Descriptor> {
        // SAFETY: NSAppleEventDescriptor.h permits a nil target. This constructs
        // a local descriptor only; the return and transaction IDs are i16/i32.
        unsafe {
            let event: Retained<Descriptor> = msg_send![Descriptor::class(),
                appleEventWithEventClass: u32::from_be_bytes(*class),
                eventID: u32::from_be_bytes(*id),
                targetDescriptor: None::<&Descriptor>,
                returnID: -1_i16,
                transactionID: 0_i32
            ];
            if let Some(reason) = reason {
                let _: () = msg_send![&*event,
                    setParamDescriptor: reason, forKeyword: u32::from_be_bytes(*b"why?")
                ];
            }
            event
        }
    }

    #[test]
    fn session_end_never_dispatches_an_app_quit_even_when_busy() {
        for code in [*b"rlgo", *b"rest", *b"shut"] {
            for reason in [
                Descriptor::descriptorWithTypeCode(u32::from_be_bytes(code)),
                Descriptor::descriptorWithEnumCode(u32::from_be_bytes(code)),
                Descriptor::descriptorWithInt32(i32::from_be_bytes(code)),
            ] {
                let quit = event(b"aevt", b"quit", Some(&reason));
                let mut called = false;
                let reply = termination_reply(Some(&quit), || {
                    called = true;
                    true
                });
                assert_eq!((reply, called), (Reply::TerminateNow, false));
            }
        }
    }

    fn assert_guarded(event: Option<&Descriptor>) {
        assert_eq!(termination_reply(event, || true), Reply::TerminateCancel);
        assert_eq!(termination_reply(event, || false), Reply::TerminateNow);
    }

    #[test]
    fn ordinary_quit_and_unrelated_events_still_ask() {
        assert_guarded(None);
        let quit = event(b"aevt", b"quit", None);
        assert_guarded(Some(&quit));
        let shutdown = Descriptor::descriptorWithTypeCode(u32::from_be_bytes(*b"shut"));
        assert_guarded(Some(&shutdown));
        assert_guarded(Some(&event(b"misc", b"quit", Some(&shutdown))));
        assert_guarded(Some(&event(b"aevt", b"oapp", Some(&shutdown))));
        // SAFETY: Set an attribute, not a parameter, on this local Apple event.
        unsafe {
            let _: () = msg_send![&*quit,
                setAttributeDescriptor: &*shutdown, forKeyword: u32::from_be_bytes(*b"why?")
            ];
        }
        assert_guarded(Some(&quit));
    }

    #[test]
    fn quit_all_unknown_and_malformed_reasons_still_ask() {
        let raw = |kind: [u8; 4], bytes: &[u8]| -> Retained<Descriptor> {
            // SAFETY: A UInt32 descriptor type and an NSData payload.
            unsafe {
                msg_send![Descriptor::class(),
                    descriptorWithDescriptorType: u32::from_be_bytes(kind),
                    data: &*NSData::with_bytes(bytes)
                ]
            }
        };
        let shutdown = u32::from_be_bytes(*b"shut").to_ne_bytes();
        for reason in [
            Descriptor::descriptorWithTypeCode(u32::from_be_bytes(*b"quia")),
            Descriptor::descriptorWithTypeCode(u32::from_be_bytes(*b"logo")),
            Descriptor::descriptorWithTypeCode(u32::from_be_bytes(*b"????")),
            Descriptor::descriptorWithString(objc2_foundation::ns_string!("shut")),
            Descriptor::nullDescriptor(),
            raw(*b"TEXT", &shutdown),
            raw(*b"type", &shutdown[..3]),
            raw(*b"type", &[shutdown, [0; 4]].concat()),
        ] {
            assert_guarded(Some(&event(b"aevt", b"quit", Some(&reason))));
        }
    }
}
