import XCTest
@testable import ZeroCodeComputerUseMacOSCore

final class ClipboardRestorePolicyTests: XCTestCase {
    private enum TestError: Error, Equatable {
        case writeFailed
        case pasteFailed
    }

    private final class FakeClipboardPasteboard: ClipboardPasteboard {
        struct Item: Equatable {
            var string: String
            var ownerType: String?
            var ownerToken: String?
        }

        var changeCount: Int = 10
        var items: [Item]
        var failPrepare: Bool = false
        var failWriteAfterClear: Bool = false
        var onWriteFailExternalCopy: String? = nil
        var clearCalls: Int = 0
        var restoreCalls: Int = 0

        init(items: [Item] = []) {
            self.items = items
        }

        func snapshotItems() -> [Item] {
            items
        }

        func prepareOwnedItem(_ text: String, ownerType: String, ownerToken: String) -> Item? {
            if failPrepare {
                return nil
            }
            return Item(string: text, ownerType: ownerType, ownerToken: ownerToken)
        }

        func clearContents() -> Int {
            clearCalls += 1
            changeCount += 1
            items = []
            return changeCount
        }

        func writePreparedItem(_ item: Item) -> Bool {
            if failWriteAfterClear {
                if let copied = onWriteFailExternalCopy {
                    simulateExternalCopy(copied)
                }
                return false
            }
            items = [item]
            return true
        }

        func currentOwnerToken(forType ownerType: String) -> String? {
            guard let first = items.first, first.ownerType == ownerType else {
                return nil
            }
            return first.ownerToken
        }

        func restoreItems(_ items: [Item]) {
            restoreCalls += 1
            changeCount += 1
            self.items = items
        }

        func simulateExternalCopy(_ text: String) {
            changeCount += 1
            items = [Item(string: text, ownerType: nil, ownerToken: nil)]
        }
    }

    private func helperSource() throws -> String {
        let here = URL(fileURLWithPath: #filePath)
        let main = here
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift")
        return try String(contentsOf: main, encoding: .utf8)
    }

    func testRestoresWhenChangeCountAndOwnerTokenMatch() throws {
        let prior = [FakeClipboardPasteboard.Item(string: "prior", ownerType: nil, ownerToken: nil)]
        let board = FakeClipboardPasteboard(items: prior)
        var bodyRan = false

        try ClipboardRestorePolicy.withTemporaryText(
            "pasted",
            pasteboard: board,
            ownerToken: "tok-1",
            onWriteFailure: { TestError.writeFailed }
        ) {
            bodyRan = true
            XCTAssertEqual(board.items.first?.string, "pasted")
            XCTAssertEqual(board.items.first?.ownerToken, "tok-1")
        }

        XCTAssertTrue(bodyRan)
        XCTAssertEqual(board.clearCalls, 1)
        XCTAssertEqual(board.restoreCalls, 1)
        XCTAssertEqual(board.items, prior)
    }

    func testClearsWhenPriorClipboardWasEmptyAndUnchanged() throws {
        let board = FakeClipboardPasteboard(items: [])

        try ClipboardRestorePolicy.withTemporaryText(
            "pasted",
            pasteboard: board,
            ownerToken: "tok-2",
            onWriteFailure: { TestError.writeFailed }
        ) {}

        XCTAssertEqual(board.restoreCalls, 1)
        XCTAssertEqual(board.items, [])
    }

    func testPreservesExternalCopyEvenWhenPriorClipboardWasEmpty() throws {
        let board = FakeClipboardPasteboard(items: [])

        try ClipboardRestorePolicy.withTemporaryText(
            "pasted",
            pasteboard: board,
            ownerToken: "tok-3",
            onWriteFailure: { TestError.writeFailed }
        ) {
            board.simulateExternalCopy("user-copy")
        }

        XCTAssertEqual(board.restoreCalls, 0)
        XCTAssertEqual(board.items.map(\.string), ["user-copy"])
    }

    func testDoesNotRestoreWhenOwnerTokenDiffersDespiteMatchingChangeCount() throws {
        let prior = [FakeClipboardPasteboard.Item(string: "prior", ownerType: nil, ownerToken: nil)]
        let board = FakeClipboardPasteboard(items: prior)

        try ClipboardRestorePolicy.withTemporaryText(
            "pasted",
            pasteboard: board,
            ownerToken: "tok-4",
            onWriteFailure: { TestError.writeFailed }
        ) {
            board.items = [FakeClipboardPasteboard.Item(string: "foreign", ownerType: nil, ownerToken: nil)]
        }

        XCTAssertEqual(board.restoreCalls, 0)
        XCTAssertEqual(board.items.map(\.string), ["foreign"])
    }

    func testPrepareFailureThrowsBeforeClearContentsAndPreservesClipboard() {
        let prior = [FakeClipboardPasteboard.Item(string: "prior", ownerType: nil, ownerToken: nil)]
        let board = FakeClipboardPasteboard(items: prior)
        board.failPrepare = true
        var bodyRan = false

        XCTAssertThrowsError(
            try ClipboardRestorePolicy.withTemporaryText(
                "pasted",
                pasteboard: board,
                ownerToken: "tok-5",
                onWriteFailure: { TestError.writeFailed }
            ) {
                bodyRan = true
            }
        ) { error in
            XCTAssertEqual(error as? TestError, .writeFailed)
        }

        XCTAssertFalse(bodyRan)
        XCTAssertEqual(board.clearCalls, 0, "prepare failure must not call clearContents")
        XCTAssertEqual(board.restoreCalls, 0)
        XCTAssertEqual(board.items, prior)
    }

    func testWriteFailureAfterClearRestoresPreviousItemsWhenStillOwned() {
        let prior = [FakeClipboardPasteboard.Item(string: "prior", ownerType: nil, ownerToken: nil)]
        let board = FakeClipboardPasteboard(items: prior)
        board.failWriteAfterClear = true
        var bodyRan = false

        XCTAssertThrowsError(
            try ClipboardRestorePolicy.withTemporaryText(
                "pasted",
                pasteboard: board,
                ownerToken: "tok-6",
                onWriteFailure: { TestError.writeFailed }
            ) {
                bodyRan = true
            }
        ) { error in
            XCTAssertEqual(error as? TestError, .writeFailed)
        }

        XCTAssertFalse(bodyRan)
        XCTAssertEqual(board.clearCalls, 1)
        XCTAssertEqual(board.restoreCalls, 1, "write failure after clear must attempt to restore prior items")
        XCTAssertEqual(board.items, prior)

        // If another app copied during the failed write, do NOT clobber its copy.
        let contested = FakeClipboardPasteboard(items: prior)
        contested.failWriteAfterClear = true
        contested.onWriteFailExternalCopy = "other-app-copy"

        XCTAssertThrowsError(
            try ClipboardRestorePolicy.withTemporaryText(
                "pasted",
                pasteboard: contested,
                ownerToken: "tok-7",
                onWriteFailure: { TestError.writeFailed }
            ) {}
        )
        XCTAssertEqual(contested.restoreCalls, 0)
        XCTAssertEqual(contested.items.map(\.string), ["other-app-copy"])
    }

    func testBodyThrowRestoresOnlyWhenStillOwned() {
        let prior = [FakeClipboardPasteboard.Item(string: "prior", ownerType: nil, ownerToken: nil)]
        let ownedBoard = FakeClipboardPasteboard(items: prior)

        XCTAssertThrowsError(
            try ClipboardRestorePolicy.withTemporaryText(
                "pasted",
                pasteboard: ownedBoard,
                ownerToken: "tok-8",
                onWriteFailure: { TestError.writeFailed }
            ) {
                throw TestError.pasteFailed
            }
        )
        XCTAssertEqual(ownedBoard.restoreCalls, 1)
        XCTAssertEqual(ownedBoard.items, prior)

        let stolenBoard = FakeClipboardPasteboard(items: prior)
        XCTAssertThrowsError(
            try ClipboardRestorePolicy.withTemporaryText(
                "pasted",
                pasteboard: stolenBoard,
                ownerToken: "tok-9",
                onWriteFailure: { TestError.writeFailed }
            ) {
                stolenBoard.simulateExternalCopy("user-copy")
                throw TestError.pasteFailed
            }
        )
        XCTAssertEqual(stolenBoard.restoreCalls, 0)
        XCTAssertEqual(stolenBoard.items.map(\.string), ["user-copy"])
    }

    func testPasteTextRoutesThroughClipboardRestorePolicyAndHandshakeExportsImmediateGrantedAtStart() throws {
        let source = try helperSource()
        XCTAssertTrue(
            source.contains("ClipboardRestorePolicy.withTemporaryText("),
            "pasteText must delegate clipboard ownership and restore to ClipboardRestorePolicy.withTemporaryText"
        )
        XCTAssertTrue(
            source.contains("item.setString(text, forType: .string)"),
            "SystemClipboardPasteboard must check item.setString return values before clearing"
        )
        XCTAssertTrue(
            source.contains("\"grantedAtStart\": ["),
            "providerHandshake must report grantedAtStart permissions"
        )
        XCTAssertTrue(
            source.contains("\"accessibility\": accessibilityTrusted()")
                && source.contains("\"screenshots\": screenCaptureTrusted()"),
            "providerHandshake must report immediate startup trust without blocking on settling"
        )
    }
}
