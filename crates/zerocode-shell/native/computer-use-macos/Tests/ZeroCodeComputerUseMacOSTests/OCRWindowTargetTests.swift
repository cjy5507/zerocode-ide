import CoreGraphics
import XCTest
@testable import ZeroCodeComputerUseMacOS
@testable import ZeroCodeComputerUseMacOSCore

final class OCRWindowTargetTests: XCTestCase {
    private let target = OCRWindowTarget(
        owner: WindowOwner(pid: 101, started: 1_800_000_000_123_456), id: 111,
        bounds: CGRect(x: -20.25, y: 60.5, width: 400, height: 300))
    private let point = CGPoint(x: 200, y: 180)
    private let display = CGRect(x: -500, y: 0, width: 1400, height: 900)
    private let line = RecognizedLine(text: "Pay 30 USD", confidence: 1,
                                      frame: CGRect(x: 155.5, y: 160, width: 80, height: 20))

    private func window(
        _ id: CGWindowID = 111, pid: pid_t = 101, frame: CGRect? = nil, onScreen: Bool = true
    ) -> [String: Any] {
        [kCGWindowNumber as String: NSNumber(value: id), kCGWindowOwnerPID as String: pid,
         kCGWindowLayer as String: 0, kCGWindowAlpha as String: CGFloat(1),
         kCGWindowIsOnscreen as String: onScreen,
         kCGWindowBounds as String: (frame ?? target.bounds).dictionaryRepresentation]
    }

    private func request() throws -> [String: JSONValue] {
        let body: [String: Any] = [
            "windowId": Int(target.id), "ocrWindow": target.answer, "borrowApp": "Fixture",
            "x": point.x, "y": point.y, "mayBorrowDesktop": true,
            "label": line.text,
            "ocrLine": ["x": line.frame.minX, "y": line.frame.minY, "width": line.frame.width, "height": line.frame.height,
                        "dx": point.x - line.frame.midX, "dy": point.y - line.frame.midY],
        ]
        return try JSONDecoder().decode([String: JSONValue].self, from: JSONSerialization.data(withJSONObject: body))
    }

    func testTheReadingSurvivesTheWireAndConfirmationButCannotGrantDesktopAccess() throws {
        var params = try request()
        XCTAssertEqual(try OCRWindowTarget.requested(params), target)
        params["confirmed"] = .bool(true)
        XCTAssertEqual(try OCRWindowTarget.requested(params), target)
        for (field, bad): (String, JSONValue?) in [
            ("background", .bool(true)), ("mayBorrowDesktop", nil), ("borrowApp", nil),
            ("confirmed", .string("true")), ("confirmedTarget", .string("")),
            ("ocrWindow", nil), ("ocrLine", nil), ("windowId", nil), ("windowId", .number(112)),
            ("windowIndex", .number(0)), ("x", .number(400)), ("y", .number(.nan)),
        ] {
            var broken = params
            broken[field] = bad
            XCTAssertThrowsError(try OCRWindowTarget.requested(broken), field)
        }
        guard case let .object(window)? = params["ocrWindow"] else { return XCTFail("missing window") }
        for key in ["id", "pid", "started", "x", "y", "width", "height"] {
            var partial = window
            partial[key] = nil
            params["ocrWindow"] = .object(partial)
            XCTAssertThrowsError(try OCRWindowTarget.requested(params), key)
        }
        XCTAssertNil(try OCRWindowTarget.requested(["x": .number(100), "y": .number(150)]))
        XCTAssertThrowsError(try OCRWindowTarget.requested(["ocrLine": .object([:])]))
    }

    func testOnlyApprovalReadsThePinnedWindowAgain() throws {
        var params = try request()
        var reads = 0
        func read() -> [RecognizedLine] {
            reads += 1
            return [line]
        }
        let original = params.removeValue(forKey: "ocrLine")
        XCTAssertEqual(try OCRWindowTarget.requested(params), target)
        try target.requireConfirmedContent(params, read: read)
        XCTAssertEqual(reads, 0)
        params["confirmed"] = .bool(true)
        params["ocrLine"] = original
        try target.requireConfirmedContent(params, read: read)
        XCTAssertEqual(reads, 1, "a declared approval has no AX label")
        params["confirmedTarget"] = .string("Pay now")
        try target.requireConfirmedContent(params, read: read)
        XCTAssertEqual(reads, 2, "an AX approval still needs the OCR line")
    }

    func testApprovalCannotMoveToAnotherRowOrToNewWordsAtTheSamePoint() throws {
        var params = try request()
        params["confirmed"] = .bool(true)
        let changed = RecognizedLine(text: "Pay 90 USD", confidence: 1, frame: line.frame)
        let moved = RecognizedLine(text: line.text, confidence: 1, frame: line.frame.offsetBy(dx: 0, dy: 30))
        let resized = RecognizedLine(text: line.text, confidence: 1, frame: line.frame.insetBy(dx: 1, dy: 0))
        for axLabel: JSONValue? in [nil, .string("Pay now")] {
            params["confirmedTarget"] = axLabel
            let pinned = try XCTUnwrap(OCRWindowTarget.requested(params))
            for replacement: [RecognizedLine] in [[], [changed], [moved], [changed, moved], [resized], [line, line]] {
                XCTAssertThrowsError(try pinned.requireConfirmedContent(params) { replacement }) {
                    XCTAssertEqual(($0 as? ProviderError)?.code, "element_not_found")
                }
            }
            XCTAssertThrowsError(try pinned.requireConfirmedContent(params) { throw OCRWindowTarget.stale })
            try pinned.requireConfirmedContent(params) { [moved, line] }
        }
    }

    func testApprovalRequiresACompleteLineAndItsOriginalOffset() throws {
        var params = try request()
        params["confirmed"] = .bool(true)
        guard case let .object(line)? = params["ocrLine"] else { return XCTFail("missing line") }
        for key in ["x", "y", "width", "height", "dx", "dy"] {
            var partial = line
            partial[key] = nil
            var broken = params
            broken["ocrLine"] = .object(partial)
            XCTAssertThrowsError(try target.requireConfirmedContent(broken) { [self.line] }, key)
        }
        for (field, bad): (String, JSONValue?) in [
            ("label", nil), ("label", .string("")), ("ocrLine", nil),
            ("x", .number(201)), ("y", .number(181)),
        ] {
            var broken = params
            broken[field] = bad
            XCTAssertThrowsError(try target.requireConfirmedContent(broken) { [self.line] }, field)
        }
    }

    func testAnIdenticalAnswerAtTheSamePlaceRequiresItsOriginalQuestion() throws {
        var params = try request()
        params["confirmed"] = .bool(true)
        guard case var .object(fields)? = params["ocrLine"] else { return XCTFail("missing line") }
        fields["anchor"] = .object([
            "text": .string("First order"), "x": .number(150), "y": .number(110),
            "width": .number(90), "height": .number(20),
        ])
        params["ocrLine"] = .object(fields)
        let frame = CGRect(x: 150, y: 110, width: 90, height: 20)
        let original = RecognizedLine(text: "First order", confidence: 1, frame: frame)
        let changed = RecognizedLine(text: "Second order", confidence: 1, frame: frame)
        let moved = RecognizedLine(text: original.text, confidence: 1, frame: frame.offsetBy(dx: 0, dy: 10))
        var reads = 0
        try target.requireConfirmedContent(params) {
            reads += 1
            return [original, line]
        }
        XCTAssertEqual(reads, 1)
        for replacement in [[line], [changed, line], [moved, line]] {
            XCTAssertThrowsError(try target.requireConfirmedContent(params) { replacement })
        }
    }

    func testAutomaticApprovalCannotTransferToAnotherLabel() {
        XCTAssertNoThrow(try target.requireApproval(nil, label: nil))
        XCTAssertNoThrow(try target.requireApproval("First", label: "First"))
        XCTAssertNoThrow(try target.requireApproval("First\n$49", label: " First\n$49\n"), "asked by it without the spaces around it")
        XCTAssertThrowsError(try target.requireApproval("First", label: "Second"))
        XCTAssertThrowsError(try target.requireApproval("First", label: nil))
    }

    func testCacheAndCaptureNeedAnOnScreenServerWindowOwnedByTheRequestedApp() {
        var unavailable = window()
        unavailable[kCGWindowSharingState as String] = 0
        var transparent = window()
        transparent[kCGWindowAlpha as String] = CGFloat(0)
        for rows: [[String: Any]] in [
            [], [[:]], [window(112)], [window(pid: 202)], [window(onScreen: false)], [unavailable], [transparent],
        ] {
            XCTAssertNil(target.owner.visibleBounds(windowId: target.id, in: rows))
        }
        XCTAssertEqual(target.owner.visibleBounds(windowId: target.id, in: [window()]), target.bounds)
    }

    func testCaptureRequiresTheSameInstanceAndExactGeometry() {
        XCTAssertNoThrow(try target.requireCapture(owner: target.owner, frame: target.bounds))
        XCTAssertThrowsError(try target.requireCapture(owner: nil, frame: target.bounds))
        XCTAssertThrowsError(try target.requireCapture(owner: target.owner, frame: nil))
        XCTAssertThrowsError(try target.requireCapture(owner: WindowOwner(pid: 101, started: 42), frame: target.bounds))
        XCTAssertThrowsError(try target.requireCapture(owner: target.owner, frame: target.bounds.offsetBy(dx: 0.25, dy: 0)))
    }

    func testMismatchedMovedHiddenOrCoveredWindowsFailBeforeAnyEvent() {
        let focused = SyntheticMouseClickDelivery.RecipientObservation.focused(target.recipient)
        let valid = window()
        var events: [HandEvent.Kind] = []
        func post(_ owner: WindowOwner?, _ observed: SyntheticMouseClickDelivery.RecipientObservation, _ rows: [[String: Any]]) throws {
            try deliverDesktopClick(at: point, button: .left, count: 1, flags: 0, post: { events.append($0.kind) }) {
                try target.requireRecipient(at: point, owner: owner, observed: observed, rows: rows, displays: [display])
            }
        }
        XCTAssertThrowsError(try post(nil, focused, [valid]))
        XCTAssertThrowsError(try post(WindowOwner(pid: 202, started: target.owner.started), focused, [valid]))
        XCTAssertThrowsError(try post(WindowOwner(pid: 101, started: 77), focused, [valid]))
        XCTAssertThrowsError(try post(target.owner, .unavailable, [valid]))
        XCTAssertThrowsError(try post(target.owner, .dismissed, [valid]))
        XCTAssertThrowsError(try post(target.owner, .focused(.init(ownerPID: 101, windowID: 112)), [valid]))
        XCTAssertThrowsError(try post(target.owner, .focused(.init(ownerPID: 202, windowID: 111)), [valid]))
        for rows: [[String: Any]] in [
            [], [[:], valid], [window(onScreen: false)], [window(pid: 202)],
            [window(frame: target.bounds.offsetBy(dx: 1, dy: 0))],
            [window(frame: target.bounds.insetBy(dx: 0, dy: 1))],
            [window(112), valid], [window(222, pid: 202), valid],
            [window(112, frame: CGRect(x: 190, y: 170, width: 20, height: 20)), valid],
        ] {
            XCTAssertThrowsError(try post(target.owner, focused, rows))
        }
        XCTAssertTrue(events.isEmpty)
        XCTAssertNoThrow(try post(target.owner, focused, [valid, window(112)]))
        XCTAssertEqual(events, [.pointerMove, .buttonDown(.left, clickState: 1), .buttonUp(.left, clickState: 1)])
    }

    func testAChangeAfterTheMoveOrFirstPressStopsTheNextPress() throws {
        for changeAt in [1, 2, 3] {
            var checks = 0
            var events: [HandEvent] = []
            let press = {
                try deliverDesktopClick(at: self.point, button: .right, count: 2, flags: 8, post: { events.append($0) }) {
                    let current = checks == changeAt ? self.window(112) : self.window()
                    checks += 1
                    try self.target.requireRecipient(
                        at: self.point, owner: self.target.owner, observed: .focused(self.target.recipient),
                        rows: [current], displays: [self.display])
                }
            }
            if changeAt == 3 {
                try press()
            } else {
                XCTAssertThrowsError(try press())
            }
            let plan: [HandEvent.Kind] = [.pointerMove, .buttonDown(.right, clickState: 1), .buttonUp(.right, clickState: 1),
                                          .buttonDown(.right, clickState: 2), .buttonUp(.right, clickState: 2)]
            XCTAssertEqual(events.map(\.kind), Array(plan.prefix(2 * changeAt - 1)))
            XCTAssertTrue(events.allSatisfy { $0.x == point.x && $0.y == point.y && $0.flags == 8 })
        }
    }

    func testStopAndTakeoverBetweenTheMoveAndPressStillWin() throws {
        for stop in [true, false] {
            let clock = FakeClock()
            let poster = RecordingPoster()
            let hand = OperatorHand(poster: poster, clock: clock, sleeper: ScriptedSleeper(clock: clock), tag: 11)
            let token = try hand.acquire(.request)
            defer { hand.relinquish(token) }
            XCTAssertThrowsError(try deliverDesktopClick(
                at: point, button: .left, count: 1, flags: 0, post: { try hand.post($0, by: token) }
            ) {
                try target.requireRecipient(at: point, owner: target.owner, observed: .focused(target.recipient),
                                            rows: [window()], displays: [display])
                if !poster.moves.isEmpty {
                    if stop { hand.stop(reason: StopReason.request) }
                    else { hand.revoke(token, reason: "person_took_control") }
                }
            })
            XCTAssertEqual(poster.moves.count, 1)
            XCTAssertTrue(poster.presses.isEmpty)
            XCTAssertTrue(hand.snapshot.held.isEmpty)
        }
    }

    func testTheCursorAndAWindowAwayFromThePointDoNotCoverTheTarget() throws {
        var cursor = window(113, pid: 303, frame: CGRect(x: 198, y: 178, width: 22, height: 32))
        cursor[kCGWindowLayer as String] = Int(CGWindowLevelForKey(.cursorWindow))
        cursor[kCGWindowOwnerName as String] = DesktopPointerPicture.ownerName
        let other = window(112, frame: CGRect(x: 120, y: 80, width: 50, height: 50))
        try target.requireRecipient(at: point, owner: target.owner, observed: .focused(target.recipient),
                                    rows: [cursor, other, window()], displays: [display])
    }
}
