import Foundation
import XCTest
@testable import ZeroCodeComputerUseMacOS
@testable import ZeroCodeComputerUseMacOSCore

/// The real connection handler and lane locks, with no running app or event
/// poster. The first read holds the lane until the test releases it.
private final class BusyApp: RequestProvider, Sendable {
    let lanes = LaneLocks()
    let reading = DispatchSemaphore(value: 0)
    let release = DispatchSemaphore(value: 0)
    let resolved = DispatchSemaphore(value: 0)
    let finished = DispatchGroup()
    let dispatched = Box<[String]>()
    let onDispatch: @Sendable () throws -> Void

    init(onDispatch: @escaping @Sendable () throws -> Void = {}) {
        self.onDispatch = onDispatch
    }

    func lane(method: String, params: [String: JSONValue]) -> String? {
        let key = RequestLane.name(method: method, app: params["app"]?.string,
                                   windowOwner: nil, borrowApp: nil, resolve: { _ in nil })
        if method != "getAppState" || params["restoreWindow"]?.bool == true { resolved.signal() }
        return key
    }

    func handle(method: String, params: [String: JSONValue]) throws -> Any {
        dispatched.value = (dispatched.value ?? []) + [method]
        try onDispatch()
        if method == "getAppState", params["restoreWindow"]?.bool != true {
            reading.signal()
            guard release.wait(timeout: .now() + 5) == .success else {
                throw ProviderError.coded("action_timeout", "the fixture did not release the read")
            }
        }
        return ["method": method]
    }

    func answer(_ method: String, _ params: [String: JSONValue] = [:]) -> [String: Any] {
        var params = params
        params["app"] = .string("Fixture")
        let request = Request(id: 1, method: method, params: params, token: nil)
        return handleRequest(provider: self, lanes: lanes, request: request,
                             expectedToken: nil, authorizedPeer: true) as? [String: Any] ?? [:]
    }

    func submit(_ method: String, _ params: [String: JSONValue] = [:]) -> Box<[String: Any]> {
        let result = Box<[String: Any]>()
        finished.enter()
        Thread.detachNewThread {
            result.value = self.answer(method, params)
            self.finished.leave()
        }
        return result
    }
}

final class ProviderQueueTests: XCTestCase {
    private func fakeHand() -> OperatorHand {
        let clock = FakeClock()
        return OperatorHand(poster: RecordingPoster(), clock: clock, sleeper: ScriptedSleeper(clock: clock), tag: 1)
    }

    func testStopAndResumeWhileReadingCancelWaitingInputsButKeepPassiveReads() throws {
        let hand = fakeHand()
        try OperatorGuardHost.resume(resetBudget: false, by: .person, hand: hand)
        let app = BusyApp()
        let read = app.submit("getAppState")
        let deadline = DispatchTime.now() + 5
        XCTAssertEqual(app.reading.wait(timeout: deadline), .success)
        let inputs = [
            app.submit("pressKey", ["key": .string("a")]),
            app.submit("pressKey", ["key": .string("b"), "background": .bool(true)]),
            app.submit("getAppState", ["restoreWindow": .bool(true)]),
            app.submit("reflexStart"),
        ]
        let passive = app.submit("readText")
        for _ in inputs + [passive] {
            XCTAssertEqual(app.resolved.wait(timeout: deadline), .success)
        }
        XCTAssertEqual(app.dispatched.value, ["getAppState"])
        OperatorGuardHost.stop(reason: StopReason.request, hand: hand)
        try OperatorGuardHost.resume(resetBudget: false, by: .person, hand: hand)
        app.release.signal()
        XCTAssertEqual(app.finished.wait(timeout: .now() + 5), .success)
        XCTAssertEqual(read.value?["ok"] as? Bool, true)
        XCTAssertEqual(passive.value?["ok"] as? Bool, true)
        for input in inputs {
            let error = try XCTUnwrap(input.value?["error"] as? [String: Any])
            XCTAssertEqual(error["code"] as? String, "stopped")
            XCTAssertEqual(error["delivery"] as? String, ActionDelivery.notDelivered.rawValue)
            XCTAssertEqual(error["retry"] as? String, ActionDelivery.notDelivered.retry)
        }
        XCTAssertEqual(app.answer("pressKey")["ok"] as? Bool, true)
        XCTAssertEqual(app.dispatched.value, ["getAppState", "readText", "pressKey"])
    }

    func testStopDuringAWindowLookupCancelsActivationAndAnyRetry() throws {
        let hand = fakeHand()
        try OperatorGuardHost.resume(resetBudget: false, by: .person, hand: hand)
        let activated = Box<Bool>()
        let app = BusyApp {
            // The request has the app lock, but the first lookup took time.
            OperatorGuardHost.stop(reason: StopReason.signal, hand: hand)
            try OperatorGuardHost.resume(resetBudget: false, by: .person, hand: hand)
            XCTAssertThrowsError(try OperatorGuardHost.admit()) {
                XCTAssertEqual(($0 as? ProviderError)?.code, "stopped")
            }
            try RequestContext.current.restoreWindow { activated.value = true }
        }
        let result = app.answer("getAppState", ["restoreWindow": .bool(true)])
        XCTAssertEqual((result["error"] as? [String: Any])?["code"] as? String, "stopped")
        XCTAssertNil(activated.value)
    }

    func testStoppedOperatorRefusesDirectRestorationAndStillAnswersTheCollector() throws {
        let hand = fakeHand()
        OperatorGuardHost.stop(reason: StopReason.request, hand: hand)
        defer { try? OperatorGuardHost.resume(resetBudget: false, by: .person, hand: hand) }
        // Omit the app so even a broken guard cannot reach a live window.
        let provider = Provider()
        XCTAssertThrowsError(try provider.handle(method: "getAppState", params: ["restoreWindow": .bool(true)])) {
            XCTAssertEqual(($0 as? ProviderError)?.code, "stopped")
        }
        XCTAssertThrowsError(try provider.handle(method: "getAppState", params: [:])) {
            XCTAssertEqual(($0 as? ProviderError)?.code, "invalid_argument")
        }
        let app = BusyApp()
        let run: [String: JSONValue] = ["run": .string("fixture"), "after": .number(0), "through": .number(0)]
        for method in ["reflexStatus", "reflexReceipts", "reflexAck", "reflexStop"] {
            XCTAssertEqual(app.answer(method, run)["ok"] as? Bool, true, method)
        }
        XCTAssertNil(app.dispatched.value)
    }
}
