import XCTest
@testable import ZeroCodeComputerUseMacOS
@testable import ZeroCodeComputerUseMacOSCore

final class SetValueDeadlineTests: XCTestCase {
    func testSlowControlCannotWriteAtOrAfterTheEarlierDeadline() throws {
        let start = 10_000
        let cases: [([String: JSONValue], Int)] = [
            ([:], Actionability.defaultWaitMs),
            (["timeoutMs": .number(375)], 375),
            (["timeoutMs": .number(Double(Actionability.longestWaitMs + 1))], Actionability.longestWaitMs),
            (["timeoutMs": .number(75), "setValueDeadlineUptimeMs": .number(Double(start + 50))], 50),
            (["timeoutMs": .number(50), "setValueDeadlineUptimeMs": .number(Double(start + 75))], 50),
            (["timeoutMs": .number(0), "setValueDeadlineUptimeMs": .number(Double(start + 50))], 50),
        ]
        for (params, budget) in cases {
            let deadline = try SetValueDeadline(params, startedMs: start)
            let context = RequestContext()
            let end = start + budget
            // The last read began in time. A late answer must not authorize a write.
            XCTAssertEqual(try deadline.remainingMs(at: end - 1), 1)
            var writes = 0
            for late in [end, end + 1] {
                XCTAssertThrowsError(try deadline.write(in: context, requireWindow: {}, nowMs: { late }) { writes += 1 }) { error in
                    XCTAssertEqual((error as? ProviderError)?.code, "action_timeout")
                }
            }
            XCTAssertEqual(writes, 0)
            XCTAssertFalse(context.sent)
        }
    }

    func testReadyControlWritesOnceWithNoPolling() throws {
        let deadline = try SetValueDeadline(["timeoutMs": .number(0), "setValueDeadlineUptimeMs": .number(120)], startedMs: 100)
        let context = RequestContext()
        var writes = 0
        try deadline.write(in: context, requireWindow: {}, nowMs: { 119 }) {
            XCTAssertTrue(context.sent)
            writes += 1
        }
        XCTAssertEqual(writes, 1)
    }

    func testQueueTimeCountsAndAMalformedDeadlineCannotRemoveTheLimit() throws {
        let queued = try SetValueDeadline(["setValueDeadlineUptimeMs": .number(99)], startedMs: 100)
        XCTAssertThrowsError(try queued.remainingMs(at: 100))
        for invalid in [JSONValue.string("100"), .number(-1), .number(1.5)] {
            XCTAssertThrowsError(try SetValueDeadline(["setValueDeadlineUptimeMs": invalid], startedMs: 100)) { error in
                XCTAssertEqual((error as? ProviderError)?.code, "invalid_argument")
            }
        }
    }

    func testASlowHitTestOrWindowCheckCannotAuthorizeALateScroll() throws {
        let deadline = try SetValueDeadline(["timeoutMs": .number(20)], startedMs: 100)
        for hitTestEnded in [119, 120] {
            var now = hitTestEnded
            let context = RequestContext()
            func scroll() throws {
                try deadline.beforeSend(requireWindow: { now += 1 }, nowMs: { now })
                context.sent = true
            }
            XCTAssertThrowsError(try scroll()) {
                XCTAssertEqual(($0 as? ProviderError)?.code, "action_timeout")
            }
            XCTAssertEqual(ActionDelivery.failed(anythingSent: context.sent).retry, "safe")
        }
    }

    func testTimingOutAfterAScrollPreservesItsDelivery() throws {
        let context = RequestContext()
        let deadline = try SetValueDeadline(["timeoutMs": .number(20)], startedMs: 100)
        try deadline.beforeSend(requireWindow: {}, nowMs: { 119 })
        context.sent = true
        XCTAssertThrowsError(try deadline.write(in: context, requireWindow: {}, nowMs: { 120 }) { XCTFail("late write") })
        let delivery = ActionDelivery.failed(anythingSent: context.sent)
        XCTAssertEqual(delivery, .uncertain)
        XCTAssertEqual(delivery.retry, "unsafe")
    }

    func testSizedAndClippedFieldsUseTheCheckedScroll() throws {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
        let code = try String(contentsOf: root.appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift"), encoding: .utf8)
        let start = try XCTUnwrap(code.range(of: "private func setValue(params:"))
        let end = try XCTUnwrap(code.range(of: "AXUIElementSetAttributeValue(", range: start.upperBound..<code.endIndex))
        let write = code[start.upperBound..<end.lowerBound]
        XCTAssertTrue(write.contains("try deadline.beforeSend(requireWindow: requireWindow)"))
        XCTAssertTrue(write.contains("try inView(found, in: snapshot) { try beforeScroll() }"))
        XCTAssertTrue(write.contains("try requireReachable(record, in: snapshot, beforeScroll: beforeScroll)"))
        XCTAssertTrue(write.contains("try deadline.write(in: context, requireWindow: requireWindow)"))
        XCTAssertTrue(code.contains("performActionChecked(record.element, \"AXScrollToVisible\", beforeSend: beforeScroll)"))

        let postWriteEnd = try XCTUnwrap(code.range(of: "private func typeText(params:", range: end.upperBound..<code.endIndex))
        let postWrite = code[end.upperBound..<postWriteEnd.lowerBound]
        XCTAssertTrue(postWrite.contains("TextReplaceOutcome.settlePoll("))
        XCTAssertFalse(postWrite.contains("usleep("), "setValue must use TextReplaceOutcome.settlePoll rather than raw usleep")
        XCTAssertTrue(postWrite.contains("deadlineMs: deadline.endMs"))
        XCTAssertTrue(postWrite.contains("OperatorHandHost.sleep("))
        XCTAssertTrue(postWrite.contains("if settled.aborted"))
        XCTAssertFalse(postWrite.contains("\"attestation\""), "stale setValue attestation plumbing must be removed")
        XCTAssertTrue(code.contains("\"guardedKeyDelivery\": true"))
        XCTAssertTrue(code.contains("requireGuardedKeyPrecondition("))
    }

    func testNativeTextReadbackAndGuardedKeyPathsUseCancellationAwareHost() throws {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
        let code = try String(contentsOf: root.appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift"), encoding: .utf8)
        let core = try String(contentsOf: root.appendingPathComponent("Sources/ZeroCodeComputerUseMacOSCore/TextReplaceOutcome.swift"), encoding: .utf8)
        XCTAssertFalse(core.contains("usleep("), "TextReplaceOutcome.swift must not use raw usleep")

        let textInputStart = try XCTUnwrap(code.range(of: "private enum TextInput {"))
        let textInputEnd = try XCTUnwrap(code.range(of: "enum KeyMap {", range: textInputStart.upperBound..<code.endIndex))
        let textInputBody = code[textInputStart.upperBound..<textInputEnd.lowerBound]
        XCTAssertFalse(textInputBody.contains("usleep("))
        XCTAssertTrue(textInputBody.contains("OperatorHandHost.sleep("))

        let pressKeyStart = try XCTUnwrap(code.range(of: "private func pressKey(params:"))
        let pressKeyEnd = try XCTUnwrap(code.range(of: "private func hotkey(params:", range: pressKeyStart.upperBound..<code.endIndex))
        let pressKeyBody = code[pressKeyStart.upperBound..<pressKeyEnd.lowerBound]
        XCTAssertTrue(pressKeyBody.contains("requireGuardedKeyPrecondition(params: params, snapshot: snapshot)"))
        XCTAssertTrue(pressKeyBody.contains("OperatorHandHost.sleep(nanoseconds: 0)"))

        let hotkeyStart = try XCTUnwrap(code.range(of: "private func hotkey(params:"))
        let hotkeyEnd = try XCTUnwrap(code.range(of: "private func pasteText(params:", range: hotkeyStart.upperBound..<code.endIndex))
        let hotkeyBody = code[hotkeyStart.upperBound..<hotkeyEnd.lowerBound]
        XCTAssertTrue(hotkeyBody.contains("requireGuardedKeyPrecondition(params: params, snapshot: snapshot)"))
        XCTAssertTrue(hotkeyBody.contains("OperatorHandHost.sleep(nanoseconds: 0)"))

        let guardStart = try XCTUnwrap(code.range(of: "private func requireGuardedKeyPrecondition("))
        let guardEnd = try XCTUnwrap(code.range(of: "private func pressKey(params:", range: guardStart.upperBound..<code.endIndex))
        let guardBody = code[guardStart.upperBound..<guardEnd.lowerBound]
        let shaRead = try XCTUnwrap(guardBody.range(of: "rawStringAttribute(record.element, kAXValueAttribute as String)"))
        let afterShaRead = guardBody[shaRead.upperBound..<guardBody.endIndex]
        XCTAssertTrue(afterShaRead.contains("askThePersonIfFirst()"))
        XCTAssertTrue(afterShaRead.contains("OperatorGuardHost.isStopped()"))
        XCTAssertTrue(afterShaRead.contains("OperatorHandHost.sleep(nanoseconds: 0)"))
        XCTAssertTrue(afterShaRead.contains("currentVerifiedFocus()"))
        XCTAssertTrue(afterShaRead.contains("CFEqual(recheckedFocus,"))
        XCTAssertTrue(afterShaRead.contains("requireValueWindow(record, in: snapshot)"))
        XCTAssertTrue(afterShaRead.contains("MarkPin.holds("))
    }

    func testGuardedKeyProofAndPreconditionEnforceIdentityAndCorePinContract() throws {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
        let code = try String(contentsOf: root.appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift"), encoding: .utf8)

        let setValueStart = try XCTUnwrap(code.range(of: "private func setValue(params:"))
        let typeTextStart = try XCTUnwrap(code.range(of: "private func typeText(params:", range: setValueStart.upperBound..<code.endIndex))
        let setValueBody = code[setValueStart.upperBound..<typeTextStart.lowerBound]
        XCTAssertFalse(setValueBody.contains("?? true"), "liveTextElementRecord check in setValue must fail closed")

        let contextStart = try XCTUnwrap(code.range(of: "private func liveElementContext("))
        let liveRecordStart = try XCTUnwrap(code.range(of: "private func liveTextElementRecord(", range: contextStart.upperBound..<code.endIndex))
        let contextBody = code[contextStart.upperBound..<liveRecordStart.lowerBound]
        XCTAssertTrue(contextBody.contains("MarkPin.hitDepth"))
        XCTAssertFalse(contextBody.contains("0..<32"))

        let proofStart = try XCTUnwrap(code.range(of: "private func guardedKeyProof("))
        let withProofStart = try XCTUnwrap(code.range(of: "private func withGuardedKeyProof(", range: proofStart.upperBound..<code.endIndex))
        let proofBody = code[proofStart.upperBound..<withProofStart.lowerBound]
        XCTAssertFalse(proofBody.contains("4.0"))
        XCTAssertFalse(proofBody.contains("MarkPin.toleranceKey"))
        XCTAssertTrue(proofBody.contains("book(for:"))
        XCTAssertTrue(proofBody.contains("fileRecords("))
        XCTAssertTrue(proofBody.contains("proof[\"elementIndex\"] ="))

        let guardStart = try XCTUnwrap(code.range(of: "private func requireGuardedKeyPrecondition("))
        let pressKeyStart = try XCTUnwrap(code.range(of: "private func pressKey(params:", range: guardStart.upperBound..<code.endIndex))
        let guardBody = code[guardStart.upperBound..<pressKeyStart.lowerBound]
        XCTAssertTrue(guardBody.contains("optionalInteger(params, \"elementIndex\")"))
        XCTAssertTrue(guardBody.contains("CFEqual(liveFocus, snapshotRecord.element)"))
        XCTAssertFalse(guardBody.contains("elementIndex: nil"), "must not fall back to text+geometry without element identity")

        for (fnSignature, gateToken) in [
            ("private func setValue(params:", "requestGuardedKeyProof"),
            ("private func typeText(params:", "requestGuardedKeyProof"),
            ("private func pasteText(params:", "requestGuardedKeyProof"),
            ("private func backgroundTypeText(", "requestProof"),
        ] {
            let fnRange = try XCTUnwrap(code.range(of: fnSignature), fnSignature)
            let nextRange = code.range(of: "\n    private func ", range: fnRange.upperBound..<code.endIndex)?.lowerBound ?? code.endIndex
            let body = code[fnRange.lowerBound..<nextRange]
            XCTAssertTrue(body.contains(gateToken), "\(fnSignature) must gate proof creation on \(gateToken)")
        }
    }

    func testSetValuePollReadsAgainOnlyOnATextFieldItsCoercionDecodedBeforeTheWrite() throws {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
        let code = try String(contentsOf: root.appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift"), encoding: .utf8)
        let start = try XCTUnwrap(code.range(of: "private func setValue(params:"))
        let end = try XCTUnwrap(code.range(of: "private func typeText(params:", range: start.upperBound..<code.endIndex))
        let setValue = code[start.upperBound..<end.lowerBound]
        // The poll reads the very element it wrote, and the text-entry flag comes from that record's role.
        XCTAssertTrue(setValue.contains("AXUIElementSetAttributeValue(record.element, kAXValueAttribute as CFString, value)"))
        XCTAssertTrue(setValue.contains("coercion.compare(readback: rawAttributeValue(record.element, kAXValueAttribute as String))"))
        XCTAssertTrue(setValue.contains("matches: { coercion.countsAsSettled($0, textEntry: MarkPin.textEntryRoles.contains(record.role)) }"))
    }

    func testSettlePollAbortsWhenFocusChangesDuringFinalRead() {
        var reads = 0
        var focused = true
        let outcome = TextReplaceOutcome.settlePoll(
            settleMs: 50,
            pollMs: 10,
            deadlineMs: 500,
            read: {
                reads += 1
                if reads == 1 {
                    focused = false
                }
                return "hello"
            },
            matches: { $0 == "hello" },
            isSameFocus: { focused },
            isWindowValid: { true },
            isCancelled: { false },
            nowMs: { 0 },
            sleepMs: { _ in }
        )
        XCTAssertTrue(outcome.aborted)
        XCTAssertTrue(outcome.focusLost)
        XCTAssertFalse(outcome.windowChanged)
        XCTAssertNil(outcome.value)
    }
}
