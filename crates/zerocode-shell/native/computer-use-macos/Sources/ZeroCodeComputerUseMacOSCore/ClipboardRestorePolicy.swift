import Foundation

/// Minimal pasteboard interface exercised by [`ClipboardRestorePolicy.withTemporaryText`].
///
/// Keeping pasteboard ownership and restore rules behind a protocol lets unit tests drive
/// atomic write failures, concurrent user copies, and error unwinding without touching the
/// machine's live `NSPasteboard.general`.
public protocol ClipboardPasteboard: AnyObject {
    associatedtype SnapshotItem
    var changeCount: Int { get }
    func snapshotItems() -> [SnapshotItem]
    func writeOwnedText(_ text: String, ownerType: String, ownerToken: String) -> Bool
    func currentOwnerToken(forType ownerType: String) -> String?
    func restoreItems(_ items: [SnapshotItem])
}

/// Ownership check for restoring `NSPasteboard.general` after a synthetic ⌘V paste.
///
/// While waiting for the target app to consume the asynchronous paste shortcut, the
/// person or another app may copy new content and advance `changeCount`. Restoring
/// unconditionally would overwrite or clear the user's new clipboard. Writing a private
/// per-paste owner marker in the same atomic item guards against changeCount collisions
/// as well.
public enum ClipboardRestorePolicy {
    public static let ownerPasteboardType = "app.zerocode.computer-use.paste-owner"

    public static func shouldRestore(
        writtenChangeCount: Int,
        currentChangeCount: Int,
        expectedOwnerToken: String? = nil,
        currentOwnerToken: String? = nil
    ) -> Bool {
        guard writtenChangeCount == currentChangeCount else {
            return false
        }
        if let expectedOwnerToken {
            return currentOwnerToken == expectedOwnerToken
        }
        return true
    }

    public static func withTemporaryText<P: ClipboardPasteboard>(
        _ text: String,
        pasteboard: P,
        ownerToken: String = UUID().uuidString,
        onWriteFailure: () -> Error,
        body: () throws -> Void
    ) throws {
        let previousItems = pasteboard.snapshotItems()
        guard pasteboard.writeOwnedText(
            text,
            ownerType: ownerPasteboardType,
            ownerToken: ownerToken
        ) else {
            throw onWriteFailure()
        }
        let writtenChangeCount = pasteboard.changeCount
        defer {
            let currentToken = pasteboard.currentOwnerToken(forType: ownerPasteboardType)
            if shouldRestore(
                writtenChangeCount: writtenChangeCount,
                currentChangeCount: pasteboard.changeCount,
                expectedOwnerToken: ownerToken,
                currentOwnerToken: currentToken
            ) {
                pasteboard.restoreItems(previousItems)
            }
        }
        try body()
    }
}
