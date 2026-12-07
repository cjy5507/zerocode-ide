/// Ownership check for restoring `NSPasteboard.general` after a synthetic ⌘V paste.
///
/// While waiting for the target app to consume the asynchronous paste shortcut, the
/// person or another app may copy new content and advance `changeCount`. Restoring
/// unconditionally would overwrite or clear the user's new clipboard.
public enum ClipboardRestorePolicy {
    public static func shouldRestore(writtenChangeCount: Int, currentChangeCount: Int) -> Bool {
        writtenChangeCount == currentChangeCount
    }
}
