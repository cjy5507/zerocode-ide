//! Ask before Tao's `applicationWillTerminate:` makes an exit irreversible.

use std::io::Write as _;
use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Imp, NSObjectProtocol as _, Sel};
use objc2::{MainThreadMarker, ffi, msg_send, sel};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply as Reply};
use objc2_foundation::{NSAppleEventDescriptor as Descriptor, NSAppleEventManager, NSData};

static HOLD_QUIT: OnceLock<Box<dyn Fn() -> bool + Send + Sync>> = OnceLock::new();

fn session_end_source(event: &Descriptor) -> Option<&'static str> {
    // SAFETY: objc2 gates these selectors on CoreServices. The class, ID,
    // keyword and descriptor type in NSAppleEventDescriptor.h are UInt32.
    // Only query an Apple event, and allow nil for the object getters.
    unsafe {
        let kind: u32 = msg_send![event, descriptorType];
        if kind.to_be_bytes() != *b"aevt" {
            return None;
        }
        let class: u32 = msg_send![event, eventClass];
        let id: u32 = msg_send![event, eventID];
        if class.to_be_bytes() != *b"aevt" || id.to_be_bytes() != *b"quit" {
            return None;
        }
        // AERegistry.h defines kAEQuitReason as a parameter. An attribute is
        // a compatibility fallback only, never a replacement for a bad parameter.
        let keyword = u32::from_be_bytes(*b"why?");
        let parameter: Option<Retained<Descriptor>> =
            msg_send![event, paramDescriptorForKeyword: keyword];
        let (reason, source) = if let Some(reason) = parameter {
            (reason, "parameter")
        } else {
            let attribute: Option<Retained<Descriptor>> =
                msg_send![event, attributeDescriptorForKeyword: keyword];
            (attribute?, "attribute")
        };
        // Foundation's scalar getters can coerce unrelated types and truncate
        // overlong payloads. Require exactly one four-byte code.
        let kind: u32 = msg_send![&*reason, descriptorType];
        if !matches!(&kind.to_be_bytes(), b"type" | b"enum" | b"long") {
            return None;
        }
        let data: Option<Retained<NSData>> = msg_send![&*reason, data];
        // Quit All (quia) does not end the login session.
        (data?.length() == 4
            && matches!(
                &reason.typeCodeValue().to_be_bytes(),
                b"rlgo" | b"rest" | b"shut"
            ))
        .then_some(source)
    }
}

fn termination_reply(event: Option<&Descriptor>, hold: impl FnOnce() -> bool) -> Reply {
    // Cancelling here cancels logout for every app. Let Tao deliver the
    // normal Exit (including saves) without starting a separate app Quit.
    if let Some(source) = event.and_then(session_end_source) {
        // A closed stderr must not turn a session end into TerminateCancel.
        let _ = writeln!(
            std::io::stderr(),
            "zerocode-shell: macOS Quit reason source: {source}"
        );
        Reply::TerminateNow
    } else if hold() {
        Reply::TerminateCancel
    } else {
        Reply::TerminateNow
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

/// Whether Quit is guarded here. Without the guard the window's close stays
/// the one exit that asks about running work.
pub(crate) fn guards_quit() -> bool {
    HOLD_QUIT.get().is_some()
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

    fn event(
        class: &[u8; 4],
        id: &[u8; 4],
        parameter: Option<&Descriptor>,
        attribute: Option<&Descriptor>,
    ) -> Retained<Descriptor> {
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
            if let Some(reason) = parameter {
                let _: () = msg_send![&*event,
                    setParamDescriptor: reason, forKeyword: u32::from_be_bytes(*b"why?")
                ];
            }
            if let Some(reason) = attribute {
                let _: () = msg_send![&*event,
                    setAttributeDescriptor: reason, forKeyword: u32::from_be_bytes(*b"why?")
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
                for (parameter, attribute) in [(Some(&*reason), None), (None, Some(&*reason))] {
                    let quit = event(b"aevt", b"quit", parameter, attribute);
                    let mut called = false;
                    let reply = termination_reply(Some(&quit), || {
                        called = true;
                        true
                    });
                    assert_eq!(
                        (reply, called),
                        (Reply::TerminateNow, false),
                        "attribute only: {}",
                        attribute.is_some()
                    );
                }
            }
        }
    }

    #[test]
    fn session_end_parameter_wins_over_quit_all_attribute() {
        let restart = Descriptor::descriptorWithTypeCode(u32::from_be_bytes(*b"rest"));
        let quit_all = Descriptor::descriptorWithTypeCode(u32::from_be_bytes(*b"quia"));
        let quit = event(b"aevt", b"quit", Some(&restart), Some(&quit_all));
        assert_eq!(termination_reply(Some(&quit), || true), Reply::TerminateNow);
    }

    fn assert_guarded(event: Option<&Descriptor>) {
        assert_eq!(termination_reply(event, || true), Reply::TerminateCancel);
        assert_eq!(termination_reply(event, || false), Reply::TerminateNow);
    }

    #[test]
    fn ordinary_quit_and_unrelated_events_still_ask() {
        assert_guarded(None);
        assert_guarded(Some(&event(b"aevt", b"quit", None, None)));
        let shutdown = Descriptor::descriptorWithTypeCode(u32::from_be_bytes(*b"shut"));
        assert_guarded(Some(&shutdown));
        for (class, id) in [(b"misc", b"quit"), (b"aevt", b"oapp")] {
            assert_guarded(Some(&event(class, id, Some(&shutdown), None)));
            assert_guarded(Some(&event(class, id, None, Some(&shutdown))));
        }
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
        let restart = Descriptor::descriptorWithTypeCode(u32::from_be_bytes(*b"rest"));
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
            assert_guarded(Some(&event(b"aevt", b"quit", Some(&reason), None)));
            assert_guarded(Some(&event(b"aevt", b"quit", None, Some(&reason))));
            assert_guarded(Some(&event(
                b"aevt",
                b"quit",
                Some(&reason),
                Some(&restart),
            )));
        }
    }
}
