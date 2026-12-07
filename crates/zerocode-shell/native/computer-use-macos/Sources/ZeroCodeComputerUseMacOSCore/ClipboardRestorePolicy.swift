import Foundation

/// Minimal pasteboard interface exercised by [`ClipboardRestorePolicy.withTemporaryText`].
///
/// Keeping item preparation, clearing, writing, ownership checks, and restoration behind a
/// protocol lets unit tests inject failures at each step without touching `NSPasteboard.general`.
public protocol ClipboardPasteboard: AnyObject {
    associatedtype SnapshotItem
    associatedtype PreparedItem
    var changeCount: Int { get }
    func snapshotItems() -> [SnapshotItem]
    func prepareOwnedItem(_ text: String, ownerType: String, ownerToken: String) -> PreparedItem?
    func clearContents() -> Int
    func writePreparedItem(_ item: PreparedItem) -> Bool
    func currentOwnerToken(forType ownerType: String) -> String?
    func restoreItems(_ items: [SnapshotItem])
}

/// Ownership check for restoring `NSPasteboard.general` after a synthetic ⌘V paste.
///
/// Preparing the pasteboard item before calling `clearContents()` ensures preparation
/// failures never wipe the user's clipboard. If `writeObjects` fails after `clearContents()`,
/// the previous snapshot is immediately restored when `changeCount` still matches the clear.
/// After a successful write, restoration runs only if both `changeCount` and the per-paste
/// private owner marker still match.
public enum ClipboardRestorePolicy {
    public static let ownerPasteboardType = "dev.zerocode.computer-use.paste-owner"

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
        guard let prepared = pasteboard.prepareOwnedItem(
            text,
            ownerType: ownerPasteboardType,
            ownerToken: ownerToken
        ) else {
            throw onWriteFailure()
        }
        let clearedChangeCount = pasteboard.clearContents()
        guard pasteboard.writePreparedItem(prepared) else {
            if pasteboard.changeCount == clearedChangeCount && !previousItems.isEmpty {
                pasteboard.restoreItems(previousItems)
            }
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
