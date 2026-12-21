import XCTest
@testable import ZeroCodeComputerUseMacOS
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

    private final class ReceiptProbeState {
        var windowValid = true
        var sameFocus = true
        var secret = false
        var withinDeadline = true
        var cancelled = false
        var proofCalls = 0
        var focusCalls = 0
    }

    private struct FinalizeReceiptCase {
        let name: String
        let initiallyVerified: Bool
        let hidden: Bool
        let requestProof: Bool
        let setup: (ReceiptProbeState) -> Void
        let onFocus: ((ReceiptProbeState, Int) -> Bool)?
        let onProof: ((ReceiptProbeState) -> String?)?
        let expected: TextReplaceOutcome.AppliedReceiptDecision<String>
        let expectedProofCalls: Int

        init(
            _ name: String,
            initiallyVerified: Bool = true,
            hidden: Bool = false,
            requestProof: Bool = true,
            setup: @escaping (ReceiptProbeState) -> Void = { _ in },
            onFocus: ((ReceiptProbeState, Int) -> Bool)? = nil,
            onProof: ((ReceiptProbeState) -> String?)? = nil,
            expected: TextReplaceOutcome.AppliedReceiptDecision<String>,
            expectedProofCalls: Int
        ) {
            self.name = name
            self.initiallyVerified = initiallyVerified
            self.hidden = hidden
            self.requestProof = requestProof
            self.setup = setup
            self.onFocus = onFocus
            self.onProof = onProof
            self.expected = expected
            self.expectedProofCalls = expectedProofCalls
        }
    }

    func testFinalizeAppliedReceiptHandlesRacesDeadlinesSecretsAndNormalEdits() {
        let cases: [FinalizeReceiptCase] = [
            FinalizeReceiptCase("focus_lost_before_proof", setup: { $0.sameFocus = false }, expected: .invalidated(.focusChanged), expectedProofCalls: 0),
            FinalizeReceiptCase("focus_lost_during_proof", onProof: { $0.sameFocus = false; return "stale" }, expected: .invalidated(.focusChanged), expectedProofCalls: 1),
            FinalizeReceiptCase("window_lost_without_proof", requestProof: false, setup: { $0.windowValid = false }, expected: .invalidated(.windowChanged), expectedProofCalls: 0),
            FinalizeReceiptCase("window_lost_during_proof", onProof: { $0.windowValid = false; return "stale" }, expected: .invalidated(.windowChanged), expectedProofCalls: 1),
            FinalizeReceiptCase("cancelled_before_proof", setup: { $0.cancelled = true }, expected: .invalidated(.readbackUnsupported), expectedProofCalls: 0),
            FinalizeReceiptCase("cancelled_during_proof", onProof: { $0.cancelled = true; return "stale" }, expected: .invalidated(.readbackUnsupported), expectedProofCalls: 1),
            FinalizeReceiptCase("timed_out_during_proof", onProof: { $0.withinDeadline = false; return "stale" }, expected: .invalidated(.readbackUnsupported), expectedProofCalls: 1),
            FinalizeReceiptCase(
                "last_focus_callback_cancels_no_proof",
                requestProof: false,
                onFocus: { state, _ in state.cancelled = true; return true },
                expected: .invalidated(.readbackUnsupported),
                expectedProofCalls: 0
            ),
            FinalizeReceiptCase(
                "last_focus_callback_cancels_with_proof",
                onFocus: { state, call in if call == 2 { state.cancelled = true }; return true },
                expected: .invalidated(.readbackUnsupported),
                expectedProofCalls: 1
            ),
            FinalizeReceiptCase(
                "last_focus_callback_expires_deadline_no_proof",
                requestProof: false,
                onFocus: { state, _ in state.withinDeadline = false; return true },
                expected: .invalidated(.readbackUnsupported),
                expectedProofCalls: 0
            ),
            FinalizeReceiptCase(
                "last_focus_callback_expires_deadline_with_proof",
                onFocus: { state, call in if call == 2 { state.withinDeadline = false }; return true },
                expected: .invalidated(.readbackUnsupported),
                expectedProofCalls: 1
            ),
            FinalizeReceiptCase("hidden_initial_no_subrole_with_proof", hidden: true, requestProof: true, expected: .invalidated(.secretField), expectedProofCalls: 0),
            FinalizeReceiptCase("hidden_initial_no_subrole_no_proof", hidden: true, requestProof: false, expected: .invalidated(.secretField), expectedProofCalls: 0),
            FinalizeReceiptCase("hidden_initial_with_focus_loss", hidden: true, setup: { $0.sameFocus = false }, expected: .invalidated(.secretField), expectedProofCalls: 0),
            FinalizeReceiptCase("became_secret_before_proof", setup: { $0.secret = true }, expected: .invalidated(.secretField), expectedProofCalls: 0),
            FinalizeReceiptCase("became_secret_during_proof", onProof: { $0.secret = true; return "stale" }, expected: .invalidated(.secretField), expectedProofCalls: 1),
            FinalizeReceiptCase("safe_mismatch_preserved", initiallyVerified: false, expected: .preserved, expectedProofCalls: 0),
            FinalizeReceiptCase("mismatch_now_hidden_redacted", initiallyVerified: false, hidden: true, requestProof: false, expected: .invalidated(.secretField), expectedProofCalls: 0),
            FinalizeReceiptCase("mismatch_becomes_secret_redacted", initiallyVerified: false, requestProof: false, setup: { $0.secret = true }, expected: .invalidated(.secretField), expectedProofCalls: 0),
            FinalizeReceiptCase("verified_with_proof", expected: .verified(proof: "valid-proof"), expectedProofCalls: 1),
            FinalizeReceiptCase("verified_without_requested_proof", requestProof: false, expected: .verified(proof: nil), expectedProofCalls: 0),
            FinalizeReceiptCase("verified_with_unavailable_proof", onProof: { _ in nil }, expected: .verified(proof: nil), expectedProofCalls: 1),
        ]

        for row in cases {
            let state = ReceiptProbeState()
            row.setup(state)
            let decision = TextReplaceOutcome.finalizeAppliedReceipt(
                initiallyVerified: row.initiallyVerified,
                expected: "s3cr3t",
                hidden: row.hidden,
                requestProof: row.requestProof,
                isWindowValid: { state.windowValid },
                isSameFocus: {
                    state.focusCalls += 1
                    return row.onFocus?(state, state.focusCalls) ?? state.sameFocus
                },
                isSecret: { state.secret },
                isWithinDeadline: { state.withinDeadline },
                isCancelled: { state.cancelled },
                prepareProof: {
                    state.proofCalls += 1
                    return row.onProof.map { $0(state) } ?? "valid-proof"
                }
            )
            XCTAssertEqual(decision, row.expected, row.name)
            XCTAssertEqual(state.proofCalls, row.expectedProofCalls, row.name)
        }
    }

    func testFinalizedAXReplaceVerificationRedactsDowngradesAndSecretsWithoutEchoingPreviews() {
        let initialMismatch: [String: Any] = [
            "state": "unverified",
            "reason": "value_mismatch",
            "expected": "s3cr3t",
            "actualPreview": "s3cr",
        ]
        let preserved = Provider.finalizedAXReplaceVerification(initialVerification: initialMismatch, decision: .preserved)
        XCTAssertEqual(preserved["reason"] as? String, "value_mismatch")
        XCTAssertEqual(preserved["expected"] as? String, "s3cr3t")
        XCTAssertEqual(preserved["actualPreview"] as? String, "s3cr")

        for failure in [
            TextReplaceOutcome.PostWriteReceiptFailure.secretField,
            .focusChanged,
            .windowChanged,
            .readbackUnsupported,
        ] {
            let redacted = Provider.finalizedAXReplaceVerification(
                initialVerification: initialMismatch,
                decision: .invalidated(failure)
            )
            XCTAssertEqual(redacted["state"] as? String, "unverified")
            XCTAssertEqual(redacted["reason"] as? String, failure.rawValue)
            XCTAssertTrue(redacted["expected"] is NSNull, "expected must be redacted on \(failure.rawValue)")
            XCTAssertTrue(redacted["actualPreview"] is NSNull, "actualPreview must be redacted on \(failure.rawValue)")
        }
    }

    /// The poll `setValue` runs after a write, as main.swift wires it: each
    /// read is judged by `compare(readback:)`, each stop by `countsAsSettled`,
    /// on the keyboard guard's 350 ms settle in 50 ms polls. The clock moves
    /// only when the poll sleeps or a hook moves it.
    private final class SetValuePoll {
        let coercion: AttributeValueCoercion
        let textEntry: Bool
        /// What each read of the field finds, `nil` for a read that failed; the last one repeats.
        let script: [CFTypeRef?]
        var reads = 0
        var sleeps: [Int] = []
        var clockMs = 1_000
        var windowValid = true
        var cancelled = false
        var afterRead: (SetValuePoll) -> Void = { _ in }
        var afterSleep: (SetValuePoll) -> Void = { _ in }

        init(readableBefore: Bool = true, textEntry: Bool = true, script: [CFTypeRef?]) {
            coercion = AttributeValueCoercion(existingValue: readableBefore ? "old" as CFString : nil, requested: "new")
            self.textEntry = textEntry
            self.script = script
        }

        func run(deadlineMs: Int? = nil) -> TextReplaceOutcome.SettledPoll<AttributeValueCoercion.ReadbackComparison> {
            TextReplaceOutcome.settlePoll(
                settleMs: 350,
                pollMs: 50,
                deadlineMs: deadlineMs,
                read: {
                    reads += 1
                    let found = script[min(reads, script.count) - 1]
                    afterRead(self)
                    return coercion.compare(readback: found)
                },
                matches: { coercion.countsAsSettled($0, textEntry: textEntry) },
                isWindowValid: { windowValid },
                isCancelled: { cancelled },
                nowMs: { clockMs },
                sleepMs: { step in
                    sleeps.append(step)
                    clockMs += step
                    afterSleep(self)
                }
            )
        }
    }

    /// 2026-12, a web search field on a busy machine: the first read after
    /// `AXSetValue` failed, the poll took that failure for its end, and the
    /// batch withheld its Return.
    func testSetValuePollReadsAgainWhenTheFirstReadFailsOnATextFieldReadableBefore() {
        let poll = SetValuePoll(script: [nil, "new" as CFString])
        let settled = poll.run()
        XCTAssertEqual(settled.value, .match(actualPreview: "new"))
        XCTAssertFalse(settled.aborted)
        XCTAssertEqual(poll.reads, 2)
        XCTAssertEqual(poll.sleeps, [50])
    }

    func testSetValuePollEndsUnsupportedWhenEveryReadFailsForTheWholeBudget() {
        // A failed read, then a value that cannot be decoded for the rest of the budget:
        // reads at 0, 50, … 350 ms, never a match.
        let poll = SetValuePoll(script: [nil, ["new"] as CFArray])
        let settled = poll.run()
        XCTAssertEqual(settled.value, .unsupported)
        XCTAssertFalse(settled.aborted)
        XCTAssertEqual(poll.reads, 8)
        XCTAssertEqual(poll.sleeps, Array(repeating: 50, count: 7))
    }

    func testSetValuePollStopsAtTheFirstFailedReadWhenTheFieldWasUnreadableBefore() {
        let poll = SetValuePoll(readableBefore: false, script: [nil, "new" as CFString])
        let settled = poll.run()
        XCTAssertEqual(settled.value, .unsupported)
        XCTAssertEqual(poll.reads, 1)
        XCTAssertEqual(poll.sleeps, [])
    }

    func testSetValuePollStopsAtTheFirstFailedReadOnAFieldThatIsNotTextEntry() {
        let poll = SetValuePoll(textEntry: false, script: [nil, "new" as CFString])
        let settled = poll.run()
        XCTAssertEqual(settled.value, .unsupported)
        XCTAssertEqual(poll.reads, 1)
        XCTAssertEqual(poll.sleeps, [])
    }

    func testSetValuePollReturnsAtOnceWhenTheFirstReadMatches() {
        for readableBefore in [true, false] {
            for textEntry in [true, false] {
                let poll = SetValuePoll(readableBefore: readableBefore, textEntry: textEntry, script: ["new" as CFString])
                let settled = poll.run()
                XCTAssertEqual(settled.value, .match(actualPreview: "new"), "readable \(readableBefore), text entry \(textEntry)")
                XCTAssertEqual(poll.reads, 1)
                XCTAssertEqual(poll.sleeps, [])
            }
        }
    }

    func testSetValuePollKeepsReadingThroughAMismatchAfterAFailedRead() {
        let poll = SetValuePoll(script: [nil, "ne" as CFString, "new" as CFString])
        let settled = poll.run()
        XCTAssertEqual(settled.value, .match(actualPreview: "new"))
        XCTAssertEqual(poll.reads, 3)
        XCTAssertEqual(poll.sleeps, [50, 50])
    }

    func testSetValuePollEndsMismatchedWhenTheFieldNeverReadsAsWritten() {
        for readableBefore in [true, false] {
            for textEntry in [true, false] {
                let poll = SetValuePoll(readableBefore: readableBefore, textEntry: textEntry, script: ["ne" as CFString])
                let settled = poll.run()
                XCTAssertEqual(settled.value, .mismatch(actualPreview: "ne"), "readable \(readableBefore), text entry \(textEntry)")
                XCTAssertEqual(poll.reads, 8)
                XCTAssertEqual(poll.sleeps, Array(repeating: 50, count: 7))
            }
        }
    }

    func testSetValuePollNeverVerifiesAMatchThatArrivesAfterTheBudgetOrTheDeadline() {
        // The second read matches but finishes 400 ms in, past the 350 ms budget.
        let pastBudget = SetValuePoll(script: [nil, "new" as CFString])
        pastBudget.afterRead = { if $0.reads == 2 { $0.clockMs += 400 } }
        let late = pastBudget.run()
        XCTAssertNil(late.value)
        XCTAssertFalse(late.aborted)
        XCTAssertEqual(pastBudget.reads, 2)

        // The deadline is 200 ms out and the second read finishes after it.
        let pastDeadline = SetValuePoll(script: [nil, "new" as CFString])
        pastDeadline.afterRead = { if $0.reads == 2 { $0.clockMs += 200 } }
        let expired = pastDeadline.run(deadlineMs: 1_200)
        XCTAssertNil(expired.value)
        XCTAssertFalse(expired.aborted)
        XCTAssertEqual(pastDeadline.reads, 2)
    }

    func testSetValuePollClearsTheValueWhenTheWindowChangesOrTheActionIsCancelled() {
        // The window changes during the read that matches: the match is not kept.
        let moved = SetValuePoll(script: [nil, "new" as CFString])
        moved.afterRead = { if $0.reads == 2 { $0.windowValid = false } }
        let windowChanged = moved.run()
        XCTAssertTrue(windowChanged.windowChanged)
        XCTAssertTrue(windowChanged.aborted)
        XCTAssertNil(windowChanged.value)
        XCTAssertEqual(moved.reads, 2)

        // The person or the operator stops the action while the poll waits to read again.
        let stopped = SetValuePoll(script: [nil, "new" as CFString])
        stopped.afterSleep = { $0.cancelled = true }
        let cancelled = stopped.run()
        XCTAssertTrue(cancelled.cancelled)
        XCTAssertTrue(cancelled.aborted)
        XCTAssertNil(cancelled.value)
        XCTAssertEqual(stopped.reads, 1)
        XCTAssertEqual(stopped.sleeps, [50])
    }
}
