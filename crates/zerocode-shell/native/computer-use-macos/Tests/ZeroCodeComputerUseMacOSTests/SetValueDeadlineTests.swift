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
                XCTAssertThrowsError(try deadline.write(in: context, nowMs: { late }) { writes += 1 }) { error in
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
        try deadline.write(in: context, nowMs: { 119 }) {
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

    func testTimingOutAfterAScrollPreservesItsDelivery() throws {
        let context = RequestContext()
        context.sent = true
        let deadline = try SetValueDeadline(["timeoutMs": .number(20)], startedMs: 100)
        XCTAssertThrowsError(try deadline.write(in: context, nowMs: { 120 }) { XCTFail("late write") })
        XCTAssertEqual(ActionDelivery.failed(anythingSent: context.sent), .uncertain)
    }
}
