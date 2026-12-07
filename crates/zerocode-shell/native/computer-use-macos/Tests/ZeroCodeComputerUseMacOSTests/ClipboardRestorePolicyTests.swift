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
        var failWrite: Bool = false
        var restoreCalls: Int = 0

        init(items: [Item] = []) {
            self.items = items
        }

        func snapshotItems() -> [Item] {
            items
        }

        func writeOwnedText(_ text: String, ownerType: String, ownerToken: String) -> Bool {
            if failWrite {
                return false
            }
            changeCount += 1
            items = [Item(string: text, ownerType: ownerType, ownerToken: ownerToken)]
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
            // Mutate contents without advancing changeCount to prove owner token check holds.
            board.items = [FakeClipboardPasteboard.Item(string: "foreign", ownerType: nil, ownerToken: nil)]
        }

        XCTAssertEqual(board.restoreCalls, 0)
        XCTAssertEqual(board.items.map(\.string), ["foreign"])
    }

    func testWriteFailureThrowsWithoutRunningBodyOrRestoringClipboard() {
        let prior = [FakeClipboardPasteboard.Item(string: "prior", ownerType: nil, ownerToken: nil)]
        let board = FakeClipboardPasteboard(items: prior)
        board.failWrite = true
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
        XCTAssertEqual(board.restoreCalls, 0)
        XCTAssertEqual(board.items, prior)
    }

    func testBodyThrowRestoresOnlyWhenStillOwned() {
        let prior = [FakeClipboardPasteboard.Item(string: "prior", ownerType: nil, ownerToken: nil)]
        let ownedBoard = FakeClipboardPasteboard(items: prior)

        XCTAssertThrowsError(
            try ClipboardRestorePolicy.withTemporaryText(
                "pasted",
                pasteboard: ownedBoard,
                ownerToken: "tok-6",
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
                ownerToken: "tok-7",
                onWriteFailure: { TestError.writeFailed }
            ) {
                stolenBoard.simulateExternalCopy("user-copy")
                throw TestError.pasteFailed
            }
        )
        XCTAssertEqual(stolenBoard.restoreCalls, 0)
        XCTAssertEqual(stolenBoard.items.map(\.string), ["user-copy"])
    }

    func testPasteTextRoutesThroughClipboardRestorePolicyAndHandshakeExportsGrantedAtStart() throws {
        let source = try helperSource()
        XCTAssertTrue(
            source.contains("ClipboardRestorePolicy.withTemporaryText("),
            "pasteText must delegate clipboard ownership and restore to ClipboardRestorePolicy.withTemporaryText"
        )
        XCTAssertTrue(
            source.contains("\"grantedAtStart\": ["),
            "providerHandshake must report grantedAtStart permissions"
        )
    }
}
