import XCTest
@testable import ZeroCodeComputerUseMacOSCore

final class ClipboardRestorePolicyTests: XCTestCase {
    private func helperSource() throws -> String {
        let here = URL(fileURLWithPath: #filePath)
        let main = here
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift")
        return try String(contentsOf: main, encoding: .utf8)
    }

    private func body(of function: String, in source: String) throws -> Substring {
        let start = try XCTUnwrap(source.range(of: function), function)
        let end = try XCTUnwrap(
            source.range(of: "\n    }\n", range: start.upperBound..<source.endIndex),
            function
        )
        return source[start.upperBound..<end.lowerBound]
    }

    func testRestoresWhenChangeCountMatchesWrittenCount() {
        XCTAssertTrue(
            ClipboardRestorePolicy.shouldRestore(writtenChangeCount: 42, currentChangeCount: 42)
        )
    }

    func testPreservesClipboardWhenChangeCountMovedDuringSettle() {
        XCTAssertFalse(
            ClipboardRestorePolicy.shouldRestore(writtenChangeCount: 42, currentChangeCount: 43)
        )
        XCTAssertFalse(
            ClipboardRestorePolicy.shouldRestore(writtenChangeCount: 42, currentChangeCount: 50)
        )
    }

    func testSimulatedRestoreHandlesEmptyAndPopulatedPreviousClipboard() {
        func simulate(
            previous: [String],
            writtenChangeCount: Int,
            currentChangeCount: Int,
            currentContents: [String]
        ) -> [String] {
            var board = currentContents
            if ClipboardRestorePolicy.shouldRestore(
                writtenChangeCount: writtenChangeCount,
                currentChangeCount: currentChangeCount
            ) {
                board = []
                if !previous.isEmpty {
                    board = previous
                }
            }
            return board
        }

        // Unchanged changeCount with prior items -> restores prior items.
        XCTAssertEqual(
            simulate(previous: ["prior"], writtenChangeCount: 10, currentChangeCount: 10, currentContents: ["pasted"]),
            ["prior"]
        )
        // Unchanged changeCount with empty prior clipboard -> clears our pasted text.
        XCTAssertEqual(
            simulate(previous: [], writtenChangeCount: 10, currentChangeCount: 10, currentContents: ["pasted"]),
            []
        )
        // Changed changeCount with prior items -> keeps user's newly copied content.
        XCTAssertEqual(
            simulate(previous: ["prior"], writtenChangeCount: 10, currentChangeCount: 11, currentContents: ["user-copy"]),
            ["user-copy"]
        )
        // Changed changeCount with empty prior clipboard -> must NOT clear user's newly copied content.
        XCTAssertEqual(
            simulate(previous: [], writtenChangeCount: 10, currentChangeCount: 11, currentContents: ["user-copy"]),
            ["user-copy"]
        )
    }

    func testPasteTextGuardsDeferRestoreWithWrittenChangeCount() throws {
        let source = try helperSource()
        let paste = try body(of: "static func pasteText(_ text: String, pid: pid_t) throws {", in: source)
        let wrote = try XCTUnwrap(paste.range(of: "pasteboard.setString(text, forType: .string)"), String(paste))
        let recorded = try XCTUnwrap(
            paste.range(of: "let writtenChangeCount = pasteboard.changeCount", range: wrote.upperBound..<paste.endIndex),
            String(paste)
        )
        let deferred = try XCTUnwrap(
            paste.range(of: "defer {", range: recorded.upperBound..<paste.endIndex),
            String(paste)
        )
        let guardRange = try XCTUnwrap(
            paste.range(
                of: "ClipboardRestorePolicy.shouldRestore(writtenChangeCount: writtenChangeCount, currentChangeCount: pasteboard.changeCount)",
                range: deferred.upperBound..<paste.endIndex
            ),
            String(paste)
        )
        let cleared = try XCTUnwrap(
            paste.range(of: "pasteboard.clearContents()", range: guardRange.upperBound..<paste.endIndex),
            String(paste)
        )
        XCTAssertTrue(guardRange.upperBound < cleared.lowerBound, String(paste))
    }
}
