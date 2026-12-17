import XCTest
@testable import ZeroCodeComputerUseMacOSCore

final class TextReplaceOutcomeTests: XCTestCase {
    func testAFailedSetIsUnavailableAndMayFallBack() {
        let outcome = TextReplaceOutcome.judge(setSucceeded: false, expected: "echo abc", readback: nil)
        XCTAssertEqual(outcome, .unavailable)
        XCTAssertTrue(outcome.allowsSyntheticFallback)
        XCTAssertNil(outcome.unverifiedReason)
    }

    func testAnExactReadbackIsVerified() {
        let outcome = TextReplaceOutcome.judge(setSucceeded: true, expected: "echo abc", readback: "echo abc")
        XCTAssertEqual(outcome, .verified)
        XCTAssertFalse(outcome.allowsSyntheticFallback)
        XCTAssertNil(outcome.unverifiedReason)
    }

    /// The terminal case: the sink drained the insert to the pty and cleared
    /// itself. The text landed once; a fallback would type it a second time.
    /// Same vocabulary as the shared Rust core the Windows provider uses.
    func testAWriteThatLandedIsNeverAFallbackCase() {
        let drained = TextReplaceOutcome.judge(setSucceeded: true, expected: "echo abc", readback: "")
        XCTAssertEqual(drained, .valueMismatch(readback: ""))
        XCTAssertFalse(drained.allowsSyntheticFallback)
        XCTAssertEqual(drained.unverifiedReason, "value_mismatch")

        let rewritten = TextReplaceOutcome.judge(setSucceeded: true, expected: "echo abc", readback: "echo  abc")
        XCTAssertEqual(rewritten, .valueMismatch(readback: "echo  abc"))
        XCTAssertFalse(rewritten.allowsSyntheticFallback)

        let unreadable = TextReplaceOutcome.judge(setSucceeded: true, expected: "echo abc", readback: nil)
        XCTAssertEqual(unreadable, .readbackUnsupported)
        XCTAssertFalse(unreadable.allowsSyntheticFallback)
        XCTAssertEqual(unreadable.unverifiedReason, "readback_unsupported")
    }

    /// Keys typed into a field are judged by the shared Rust core's case table.
    func testTypedKeysAreJudgedByTheSharedCaseTable() throws {
        let rows = try SharedCaseTable.rows("typed_landing.tsv")
        XCTAssertGreaterThanOrEqual(rows.count, 6)
        let cell = { (word: String) -> String? in
            switch word {
            case "<empty>": return ""
            case "<unread>": return nil
            default: return word
            }
        }
        for row in rows {
            let outcome = TextReplaceOutcome.judgeTyped(before: cell(row[0]) ?? "", expected: cell(row[1]) ?? "", after: cell(row[2]))
            XCTAssertEqual(outcome.unverifiedReason ?? "verified", row[3], "\(row)")
        }
    }

    func testSettleReadbackHandlesDelayedSuccessFocusLossToSameTextWindowChangeAndCancellation() {
        // 1) Delayed success: converges on poll 3 without extra sleep after match.
        var reads = ["he", "hel", "hello"]
        var slept = 0
        let delayed = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 300,
            pollMs: 50,
            readback: { reads.removeFirst() },
            sleepMs: { slept += $0 }
        )
        XCTAssertEqual(delayed, .init(value: "hello", focusLost: false, windowChanged: false, cancelled: false))
        XCTAssertEqual(slept, 100)

        // 2) Focus change to another field holding the exact same text must NOT pass as verified.
        var focusPoll = 0
        let focusMoved = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 300,
            pollMs: 50,
            readback: { "hello" },
            isSameFocus: {
                focusPoll += 1
                return focusPoll == 1
            },
            sleepMs: { _ in }
        )
        XCTAssertTrue(focusMoved.focusLost)

        // 3) Window change aborts immediately.
        let winChanged = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 300,
            pollMs: 50,
            readback: { "he" },
            isWindowValid: { false },
            sleepMs: { _ in XCTFail("must not sleep after window changed") }
        )
        XCTAssertTrue(winChanged.windowChanged)

        // 4) Stop/cancellation aborts immediately before sleeping.
        var stopped = false
        var cancelSleeps = 0
        let cancelled = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 300,
            pollMs: 50,
            readback: { "he" },
            isCancelled: { stopped },
            sleepMs: {
                cancelSleeps += $0
                stopped = true
            }
        )
        XCTAssertTrue(cancelled.cancelled)
        XCTAssertEqual(cancelSleeps, 50)
    }
}
