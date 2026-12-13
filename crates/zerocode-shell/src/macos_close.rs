//! Ask independently of WebKit when it cannot display the close question.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSAlert, NSAlertSecondButtonReturn, NSApplication};
use objc2_foundation::NSString;

pub(crate) fn confirm(locale: &str) -> bool {
    let Some(main) = MainThreadMarker::new() else {
        return false;
    };
    let (title, cancel, quit) = crate::native_close::labels(locale);
    #[allow(deprecated)] // activate() alone needs macOS 14.
    NSApplication::sharedApplication(main).activateIgnoringOtherApps(true);
    let alert = NSAlert::new(main);
    alert.setMessageText(&NSString::from_str(title));
    // Keep Return on Cancel regardless of AppKit's localized shortcuts.
    let stay = alert.addButtonWithTitle(&NSString::from_str(cancel));
    let leave = alert.addButtonWithTitle(&NSString::from_str(quit));
    stay.setKeyEquivalent(&NSString::from_str("\r"));
    leave.setKeyEquivalent(&NSString::from_str(""));
    alert.runModal() == NSAlertSecondButtonReturn
}
