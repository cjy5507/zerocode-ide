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
        XCTAssertNil(cancelled.value)
        XCTAssertEqual(cancelSleeps, 50)
    }

    func testCancellationOrFocusOrWindowLossDuringFinalExactMatchNeverVerifies() {
        // Cancellation occurring during the final exact-match read makes verification impossible.
        var cancelledDuringFinalRead = false
        let cancelledFinal = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 300,
            pollMs: 50,
            readback: {
                cancelledDuringFinalRead = true
                return "hello"
            },
            isCancelled: { cancelledDuringFinalRead },
            sleepMs: { _ in XCTFail("must not sleep after immediate cancelled read") }
        )
        XCTAssertTrue(cancelledFinal.cancelled)
        XCTAssertTrue(cancelledFinal.aborted)
        XCTAssertNil(cancelledFinal.value)
        XCTAssertNotEqual(TextReplaceOutcome.judge(setSucceeded: true, expected: "hello", settled: cancelledFinal), .verified)
        XCTAssertNotEqual(TextReplaceOutcome.judgeTyped(before: "", expected: "hello", settled: cancelledFinal), .verified)

        // Focus moving to another field holding identical text during delayed poll cannot verify.
        var poll = 0
        var sameFocus = true
        let movedToIdentical = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 300,
            pollMs: 50,
            readback: {
                poll += 1
                if poll == 2 {
                    sameFocus = false
                    return "hello"
                }
                return "he"
            },
            isSameFocus: { sameFocus },
            sleepMs: { _ in }
        )
        XCTAssertTrue(movedToIdentical.focusLost)
        XCTAssertTrue(movedToIdentical.aborted)
        XCTAssertNil(movedToIdentical.value)
        XCTAssertNotEqual(TextReplaceOutcome.judge(setSucceeded: true, expected: "hello", settled: movedToIdentical), .verified)
        XCTAssertNotEqual(TextReplaceOutcome.judgeTyped(before: "he", expected: "hello", settled: movedToIdentical), .verified)

        // Window loss during final exact match cannot verify.
        var windowValid = true
        let windowLostFinal = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 300,
            pollMs: 50,
            readback: {
                windowValid = false
                return "hello"
            },
            isWindowValid: { windowValid },
            sleepMs: { _ in XCTFail("must not sleep after window loss") }
        )
        XCTAssertTrue(windowLostFinal.windowChanged)
        XCTAssertTrue(windowLostFinal.aborted)
        XCTAssertNil(windowLostFinal.value)
        XCTAssertNotEqual(TextReplaceOutcome.judge(setSucceeded: true, expected: "hello", settled: windowLostFinal), .verified)
        XCTAssertNotEqual(TextReplaceOutcome.judgeTyped(before: "", expected: "hello", settled: windowLostFinal), .verified)

        // Even if a caller passed an aborted SettledReadback carrying expected value, judge refuses .verified.
        let forged = TextReplaceOutcome.SettledReadback(value: "hello", focusLost: false, windowChanged: false, cancelled: true)
        XCTAssertNotEqual(TextReplaceOutcome.judge(setSucceeded: true, expected: "hello", settled: forged), .verified)
        XCTAssertNotEqual(TextReplaceOutcome.judgeTyped(before: "", expected: "hello", settled: forged), .verified)
    }

    func testSettleReadbackCountsTimeSpentInReadsAgainstMonotonicBudget() {
        // Each AX read takes 60 ms out of a 100 ms settle budget.
        var clockMs = 1_000
        var reads = 0
        var sleeps: [Int] = []
        let settled = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 100,
            pollMs: 50,
            readback: {
                reads += 1
                clockMs += 60
                return "he"
            },
            nowMs: { clockMs },
            sleepMs: { step in
                sleeps.append(step)
                clockMs += step
            }
        )
        XCTAssertEqual(reads, 2)
        XCTAssertEqual(sleeps, [40])
        XCTAssertEqual(clockMs - 1_000, 160)
        XCTAssertEqual(settled, .init(value: "he", focusLost: false, windowChanged: false, cancelled: false))

        // Immediate exact match succeeds without sleeping even when settleMs is zero.
        var immediateReads = 0
        let immediate = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 0,
            pollMs: 0,
            readback: {
                immediateReads += 1
                return "hello"
            },
            nowMs: { 500 },
            sleepMs: { _ in XCTFail("immediate match must not sleep") }
        )
        XCTAssertEqual(immediateReads, 1)
        XCTAssertEqual(immediate, .init(value: "hello", focusLost: false, windowChanged: false, cancelled: false))

        // A matching read that completes after the settle budget must NEVER verify.
        var lateClockMs = 1_000
        let lateMatch = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 100,
            pollMs: 50,
            readback: {
                lateClockMs += 60
                return lateClockMs >= 1_160 ? "hello" : "he"
            },
            nowMs: { lateClockMs },
            sleepMs: { step in lateClockMs += step }
        )
        XCTAssertNotEqual(
            TextReplaceOutcome.judge(setSucceeded: true, expected: "hello", settled: lateMatch),
            .verified
        )
        XCTAssertNil(lateMatch.value)

        // An initial read that runs past settleMs or past an explicit deadlineMs must NOT verify.
        var expiredClock = 2_000
        let expiredInitial = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 50,
            pollMs: 25,
            deadlineMs: 2_020,
            readback: {
                expiredClock += 30
                return "hello"
            },
            nowMs: { expiredClock },
            sleepMs: { _ in XCTFail("expired initial read must not sleep") }
        )
        XCTAssertNotEqual(
            TextReplaceOutcome.judge(setSucceeded: true, expected: "hello", settled: expiredInitial),
            .verified
        )

        // Already-expired deadlineMs fails before reading or marking verified.
        var zeroReads = 0
        let alreadyExpired = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 0,
            pollMs: 0,
            deadlineMs: 500,
            readback: {
                zeroReads += 1
                return "hello"
            },
            nowMs: { 500 },
            sleepMs: { _ in XCTFail("already expired deadline must not sleep") }
        )
        XCTAssertEqual(zeroReads, 0)
        XCTAssertNotEqual(
            TextReplaceOutcome.judge(setSucceeded: true, expected: "hello", settled: alreadyExpired),
            .verified
        )

        // Focus loss or cancellation on the last read (even when settleMs == 0) aborts and clears value.
        var focusOnLastRead = true
        let lostOnLast = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 0,
            pollMs: 0,
            readback: {
                focusOnLastRead = false
                return "hello"
            },
            isSameFocus: { focusOnLastRead }
        )
        XCTAssertTrue(lostOnLast.focusLost)
        XCTAssertNil(lostOnLast.value)
        XCTAssertNotEqual(
            TextReplaceOutcome.judge(setSucceeded: true, expected: "hello", settled: lostOnLast),
            .verified
        )

        var cancelledOnLastRead = false
        let cancelledOnLast = TextReplaceOutcome.settleReadback(
            expected: "hello",
            settleMs: 0,
            pollMs: 0,
            readback: {
                cancelledOnLastRead = true
                return "hello"
            },
            isCancelled: { cancelledOnLastRead }
        )
        XCTAssertTrue(cancelledOnLast.cancelled)
        XCTAssertNil(cancelledOnLast.value)
        XCTAssertNotEqual(
            TextReplaceOutcome.judge(setSucceeded: true, expected: "hello", settled: cancelledOnLast),
            .verified
        )
    }

    func testFinalizeAppliedReceiptRejectsChangedFocusOrWindowBeforeAndDuringProofPreparation() {
        var proofCalls = 0
        let focusLostImmediate = TextReplaceOutcome.finalizeAppliedReceipt(
            initiallyVerified: true,
            expected: "hello",
            requestProof: true,
            isWindowValid: { true },
            isSameFocus: { false },
            isCancelled: { false },
            prepareProof: {
                proofCalls += 1
                return "proof"
            }
        )
        XCTAssertFalse(focusLostImmediate.isVerified)
        XCTAssertEqual(focusLostImmediate.unverifiedReason, "focus_changed")
        XCTAssertNil(focusLostImmediate.proof)
        XCTAssertNil(focusLostImmediate.downgradeActualPreview)
        XCTAssertFalse(focusLostImmediate.allowsSyntheticFallback)
        XCTAssertEqual(proofCalls, 0)

        var sameFocus = true
        let focusLostDuringProof = TextReplaceOutcome.finalizeAppliedReceipt(
            initiallyVerified: true,
            expected: "hello",
            requestProof: true,
            isWindowValid: { true },
            isSameFocus: { sameFocus },
            isCancelled: { false },
            prepareProof: {
                sameFocus = false
                return "stale-proof"
            }
        )
        XCTAssertFalse(focusLostDuringProof.isVerified)
        XCTAssertEqual(focusLostDuringProof.unverifiedReason, "focus_changed")
        XCTAssertNil(focusLostDuringProof.proof)
        XCTAssertNil(focusLostDuringProof.downgradeActualPreview)
        XCTAssertFalse(focusLostDuringProof.allowsSyntheticFallback)

        let windowLostImmediate = TextReplaceOutcome.finalizeAppliedReceipt(
            initiallyVerified: true,
            expected: "hello",
            requestProof: false,
            isWindowValid: { false },
            isSameFocus: { true },
            isCancelled: { false },
            prepareProof: {
                XCTFail("proof must not be prepared when not requested")
                return "proof"
            }
        )
        XCTAssertFalse(windowLostImmediate.isVerified)
        XCTAssertEqual(windowLostImmediate.unverifiedReason, "window_changed")
        XCTAssertNil(windowLostImmediate.proof)
        XCTAssertNil(windowLostImmediate.downgradeActualPreview)
        XCTAssertFalse(windowLostImmediate.allowsSyntheticFallback)

        var windowValid = true
        let windowLostDuringProof = TextReplaceOutcome.finalizeAppliedReceipt(
            initiallyVerified: true,
            expected: "hello",
            requestProof: true,
            isWindowValid: { windowValid },
            isSameFocus: { true },
            isCancelled: { false },
            prepareProof: {
                windowValid = false
                return "stale-proof"
            }
        )
        XCTAssertFalse(windowLostDuringProof.isVerified)
        XCTAssertEqual(windowLostDuringProof.unverifiedReason, "window_changed")
        XCTAssertNil(windowLostDuringProof.proof)
        XCTAssertNil(windowLostDuringProof.downgradeActualPreview)
        XCTAssertFalse(windowLostDuringProof.allowsSyntheticFallback)
    }

    func testFinalizeAppliedReceiptRejectsCancellationAndTimeoutAfterExactReadIncludingDuringProofPreparation() {
        var proofCalls = 0
        let cancelledImmediate = TextReplaceOutcome.finalizeAppliedReceipt(
            initiallyVerified: true,
            expected: "hello",
            requestProof: true,
            isWindowValid: { true },
            isSameFocus: { true },
            isCancelled: { true },
            prepareProof: {
                proofCalls += 1
                return "proof"
            }
        )
        XCTAssertFalse(cancelledImmediate.isVerified)
        XCTAssertEqual(cancelledImmediate.unverifiedReason, "value_mismatch")
        XCTAssertNil(cancelledImmediate.proof)
        XCTAssertNil(cancelledImmediate.downgradeActualPreview)
        XCTAssertFalse(cancelledImmediate.allowsSyntheticFallback)
        XCTAssertEqual(proofCalls, 0)

        var cancelled = false
        let cancelledDuringProof = TextReplaceOutcome.finalizeAppliedReceipt(
            initiallyVerified: true,
            expected: "hello",
            requestProof: true,
            isWindowValid: { true },
            isSameFocus: { true },
            isCancelled: { cancelled },
            prepareProof: {
                cancelled = true
                return "stale-proof"
            }
        )
        XCTAssertFalse(cancelledDuringProof.isVerified)
        XCTAssertEqual(cancelledDuringProof.unverifiedReason, "value_mismatch")
        XCTAssertNil(cancelledDuringProof.proof)
        XCTAssertNil(cancelledDuringProof.downgradeActualPreview)
        XCTAssertFalse(cancelledDuringProof.allowsSyntheticFallback)

        var withinDeadline = true
        let timedOutDuringProof = TextReplaceOutcome.finalizeAppliedReceipt(
            initiallyVerified: true,
            expected: "hello",
            requestProof: true,
            isWindowValid: { true },
            isSameFocus: { true },
            isWithinDeadline: { withinDeadline },
            isCancelled: { false },
            prepareProof: {
                withinDeadline = false
                return "stale-proof"
            }
        )
        XCTAssertFalse(timedOutDuringProof.isVerified)
        XCTAssertEqual(timedOutDuringProof.unverifiedReason, "readback_unsupported")
        XCTAssertNil(timedOutDuringProof.proof)
        XCTAssertNil(timedOutDuringProof.downgradeActualPreview)
        XCTAssertFalse(timedOutDuringProof.allowsSyntheticFallback)
    }

    func testFinalizeAppliedReceiptPreservesOriginalMismatchWithoutProofOrFallback() {
        var proofCalls = 0
        let mismatch = TextReplaceOutcome.finalizeAppliedReceipt(
            initiallyVerified: false,
            expected: "hello",
            requestProof: true,
            isWindowValid: { true },
            isSameFocus: { true },
            isCancelled: { false },
            prepareProof: {
                proofCalls += 1
                return "proof"
            }
        )
        XCTAssertFalse(mismatch.isVerified)
        XCTAssertNil(mismatch.downgradeReason)
        XCTAssertNil(mismatch.unverifiedReason)
        XCTAssertNil(mismatch.proof)
        XCTAssertFalse(mismatch.allowsSyntheticFallback)
        XCTAssertEqual(proofCalls, 0)
    }

    func testFinalizeAppliedReceiptSuppressesSecretPreviewAndPreservesValidEditsWithOrWithoutProof() {
        let hiddenDowngrade = TextReplaceOutcome.finalizeAppliedReceipt(
            initiallyVerified: true,
            expected: "s3cr3t",
            hidden: true,
            requestProof: true,
            isWindowValid: { true },
            isSameFocus: { false },
            isCancelled: { false },
            prepareProof: { "proof" }
        )
        XCTAssertFalse(hiddenDowngrade.isVerified)
        XCTAssertEqual(hiddenDowngrade.unverifiedReason, "focus_changed")
        XCTAssertNil(hiddenDowngrade.downgradeExpected)
        XCTAssertNil(hiddenDowngrade.downgradeActualPreview)
        XCTAssertNil(hiddenDowngrade.proof)
        XCTAssertFalse(hiddenDowngrade.allowsSyntheticFallback)

        let becameSecret = TextReplaceOutcome.finalizeAppliedReceipt(
            initiallyVerified: true,
            expected: "s3cr3t",
            hidden: false,
            requestProof: true,
            isWindowValid: { true },
            isSameFocus: { true },
            isSecret: { true },
            isCancelled: { false },
            prepareProof: { "proof" }
        )
        XCTAssertFalse(becameSecret.isVerified)
        XCTAssertEqual(becameSecret.unverifiedReason, "secret_field")
        XCTAssertNil(becameSecret.downgradeExpected)
        XCTAssertNil(becameSecret.downgradeActualPreview)
        XCTAssertNil(becameSecret.proof)
        XCTAssertFalse(becameSecret.allowsSyntheticFallback)

        let withProof = TextReplaceOutcome.finalizeAppliedReceipt(
            initiallyVerified: true,
            expected: "hello",
            requestProof: true,
            isWindowValid: { true },
            isSameFocus: { true },
            isCancelled: { false },
            prepareProof: { "valid-proof" }
        )
        XCTAssertTrue(withProof.isVerified)
        XCTAssertNil(withProof.unverifiedReason)
        XCTAssertEqual(withProof.proof, "valid-proof")
        XCTAssertFalse(withProof.allowsSyntheticFallback)

        var unrequestedProofCalls = 0
        let withoutRequestedProof = TextReplaceOutcome.finalizeAppliedReceipt(
            initiallyVerified: true,
            expected: "hello",
            requestProof: false,
            isWindowValid: { true },
            isSameFocus: { true },
            isCancelled: { false },
            prepareProof: {
                unrequestedProofCalls += 1
                return "valid-proof"
            }
        )
        XCTAssertTrue(withoutRequestedProof.isVerified)
        XCTAssertNil(withoutRequestedProof.unverifiedReason)
        XCTAssertNil(withoutRequestedProof.proof)
        XCTAssertFalse(withoutRequestedProof.allowsSyntheticFallback)
        XCTAssertEqual(unrequestedProofCalls, 0)

        let unavailableProof = TextReplaceOutcome.finalizeAppliedReceipt(
            initiallyVerified: true,
            expected: "hello",
            requestProof: true,
            isWindowValid: { true },
            isSameFocus: { true },
            isCancelled: { false },
            prepareProof: { nil as String? }
        )
        XCTAssertTrue(unavailableProof.isVerified)
        XCTAssertNil(unavailableProof.unverifiedReason)
        XCTAssertNil(unavailableProof.proof)
        XCTAssertFalse(unavailableProof.allowsSyntheticFallback)
    }
}
