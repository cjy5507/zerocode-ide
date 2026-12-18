import XCTest
@testable import ZeroCodeComputerUseMacOS
@testable import ZeroCodeComputerUseMacOSCore

final class SmoothPointerPathTests: XCTestCase {
    private typealias Point = SmoothPointerPath.Point

    func testFractionalTargetOnAnotherDisplayLandsExactly() {
        let end = Point(x: 0.1, y: -0.2)
        let path = SmoothPointerPath.points(from: Point(x: -1920.75, y: 1080.5), to: end, steps: 24)
        XCTAssertEqual(path.last, end)
    }

    func testShortLongAndTinyReachesAndDragsEaseWithoutReversingOrStalling() throws {
        for (start, end) in [(Point(x: 10, y: 12), Point(x: 12, y: 11)),
                             (Point(x: -1920, y: 1080), Point(x: 2559, y: -1400)),
                             (Point(x: 32, y: 30), Point(x: 38.25, y: 36.25))] {
            for fast in [false, true] {
                let reach = SmoothPointerPath.waypoints(from: start, to: end, fast: fast)
                let duration = SmoothPointerPath.glideSeconds(from: start, to: end, fast: fast)
                XCTAssertLessThanOrEqual(Double(reach.count - 1) * SmoothPointerPath.defaultDriveStepSeconds, duration)
                let bow = fast ? SmoothPointerPath.fastArcShare : SmoothPointerPath.defaultDriveBow
                let drag = SmoothPointerPath.handPoints(from: start, to: end, steps: 24, bow: bow * 0.5)
                for path in [reach, drag] {
                    XCTAssertEqual(path.last, end)
                    let target = CGRect(x: end.x - 0.5, y: end.y - 0.5, width: 1, height: 1)
                    let last = try XCTUnwrap(path.last)
                    XCTAssertTrue(target.contains(CGPoint(x: last.x, y: last.y)))
                    let speed = zip([start] + path, path).map { a, b in
                        let dx = b.x - a.x, dy = b.y - a.y
                        XCTAssertGreaterThan(dx * (end.x - start.x) + dy * (end.y - start.y), 0)
                        return hypot(dx, dy)
                    }
                    let peak = try XCTUnwrap(speed.firstIndex(of: speed.max()!))
                    XCTAssertGreaterThan(peak, 0)
                    XCTAssertLessThan(peak, speed.count - 1)
                    for i in 1..<speed.count {
                        if i <= peak { XCTAssertGreaterThanOrEqual(speed[i], speed[i - 1]) }
                        else { XCTAssertLessThanOrEqual(speed[i], speed[i - 1]) }
                    }
                }
            }
        }
    }

    func testTakeoverCancelsTheDueMoveBeforeAnyEventIsMade() throws {
        enum Takeover: Error { case pointing }
        let path = PointerSchedule.steps(from: .init(x: 0, y: 0), to: .init(x: 5, y: 5),
                                         count: 8, eased: true, stepNs: 1, startNs: 0)
        var checks = 0
        try OperatorHandHost.whileHeld {
            XCTAssertThrowsError(try OperatorHandHost.walk(path, beforePost: {
                checks += 1
                throw Takeover.pointing
            }) { _ in
                XCTFail("a takeover must not make even the first event")
                return HandEvent(.pointerMove)
            }) { XCTAssertTrue($0 is Takeover) }
        }
        XCTAssertEqual(checks, 1)
    }

    func testStopReleasesADragBeforeAnotherWaypoint() throws {
        let clock = FakeClock()
        let sleeper = ScriptedSleeper(clock: clock)
        let poster = RecordingPoster()
        let hand = OperatorHand(poster: poster, clock: clock, sleeper: sleeper, tag: 1)
        let token = try hand.acquire(.request)
        defer { hand.relinquish(token) }
        let path = SmoothPointerPath.handPoints(from: Point(x: 0, y: 0), to: Point(x: 300, y: 200),
                                                steps: 24, bow: SmoothPointerPath.defaultDriveBow * 0.5)
        try hand.post(HandEvent(.buttonDown(.left, clickState: 1)), by: token)
        try hand.post(HandEvent(.buttonDrag(.left, clickState: 1), x: path[0].x, y: path[0].y), by: token)
        let now = clock.nowNs()
        sleeper.onSleep = { [weak hand] _, _ in
            XCTAssertEqual(hand?.stop(reason: StopReason.hotkey).released, [.button(.left)])
            XCTAssertEqual(clock.nowNs(), now)
            XCTAssertEqual(poster.releases.count, 1)
        }
        XCTAssertThrowsError(try hand.sleep(untilNs: now + 8_000_000, by: token))
        XCTAssertThrowsError(try hand.post(HandEvent(.buttonDrag(.left, clickState: 1), x: path[1].x, y: path[1].y), by: token))
        XCTAssertEqual(poster.events.count, 3)
    }

    func testAStepIsAPlainJumpToTheTarget() {
        let pts = SmoothPointerPath.points(from: .init(x: 0, y: 0), to: .init(x: 100, y: 50), steps: 1)
        XCTAssertEqual(pts, [.init(x: 100, y: 50)])
    }

    func testAStepPathEndsExactlyOnTheTargetAndEasesInAndOut() {
        let pts = SmoothPointerPath.points(from: .init(x: 0, y: 0), to: .init(x: 100, y: 0), steps: 10)
        XCTAssertEqual(pts.count, 10)
        XCTAssertEqual(pts.last, .init(x: 100, y: 0))
        // Eased: the first step moves less than a linear tenth, the middle step about half.
        XCTAssertLessThan(pts[0].x, 10)
        XCTAssertEqual(pts[4].x, 50, accuracy: 0.001)
        // Monotone: no backtracking along the way.
        for (a, b) in zip(pts, pts.dropFirst()) { XCTAssertLessThanOrEqual(a.x, b.x) }
    }

    func testAHandsReachArcsByItsBowAndEndsOnTheTarget() {
        let start = SmoothPointerPath.Point(x: 0, y: 0)
        let end = SmoothPointerPath.Point(x: 200, y: 0)
        let arc = SmoothPointerPath.handPoints(from: start, to: end, steps: 20, bow: 0.1)
        XCTAssertEqual(arc.last, end)
        // Halfway in time is halfway along, and the middle stands a tenth of the
        // distance off the line, on the bow's side.
        XCTAssertEqual(arc[9].x, 100, accuracy: 0.001)
        XCTAssertEqual(arc[9].y, 20, accuracy: 0.001)
        XCTAssertLessThan(SmoothPointerPath.handPoints(from: start, to: end, steps: 20, bow: -0.1)[9].y, -19)
        // A long reach stands off no more than the cap.
        let far = SmoothPointerPath.handPoints(from: start, to: .init(x: 2_000, y: 0), steps: 20, bow: 0.1)
        XCTAssertEqual(far[9].y, SmoothPointerPath.maxBowPoints, accuracy: 0.001)
        XCTAssertEqual(SmoothPointerPath.handPoints(from: start, to: start, steps: 5, bow: 0.1).last, start)
        // Never back the way it came.
        for (a, b) in zip(arc, arc.dropFirst()) { XCTAssertLessThanOrEqual(a.x, b.x + 1e-9) }
    }

    func testAHandStartsAndSettlesSlowerThanItMovesInTheMiddle() {
        XCTAssertEqual(SmoothPointerPath.handShare(0), 0)
        XCTAssertEqual(SmoothPointerPath.handShare(1), 1)
        XCTAssertEqual(SmoothPointerPath.handShare(0.5), 0.5, accuracy: 1e-12)
        XCTAssertLessThan(SmoothPointerPath.handShare(0.1), 0.01)
        XCTAssertGreaterThan(SmoothPointerPath.handShare(0.9), 0.99)
    }

    func testAReachTakesLongerTheFartherItGoesWithinAgentDesktopsRange() {
        XCTAssertEqual(SmoothPointerPath.glideSeconds(distance: 0), 0.09)
        let near = SmoothPointerPath.glideSeconds(distance: 72)
        XCTAssertEqual(near, 0.09 + 0.06 * 2, accuracy: 1e-9, "72 pt is two doublings of a 24 pt control")
        XCTAssertLessThan(near, SmoothPointerPath.glideSeconds(distance: 300))
        XCTAssertEqual(SmoothPointerPath.glideSeconds(distance: 5_000), 0.32)
    }

    func testZeroOrNegativeStepsStillReachTheTarget() {
        XCTAssertEqual(SmoothPointerPath.points(from: .init(x: 1, y: 1), to: .init(x: 2, y: 2), steps: 0).last, .init(x: 2, y: 2))
    }

    func testMinimumJerkAsymmetricCubicBezierHasBellVelocityAndDriveWaypoints() {
        let start = SmoothPointerPath.Point(x: 50, y: 80)
        let end = SmoothPointerPath.Point(x: 650, y: 440)
        let pts = SmoothPointerPath.waypoints(from: start, to: end)
        XCTAssertGreaterThan(pts.count, 10)
        XCTAssertEqual(pts.last, end)

        // Asymmetric cubic Bezier: early arc displacement exceeds mirror late displacement.
        let flat = SmoothPointerPath.handPoints(from: .init(x: 0, y: 0), to: .init(x: 200, y: 0), steps: 20, bow: 0.1)
        XCTAssertGreaterThan(flat[4].y, flat[14].y)

        // Bell-shaped minimum-jerk speed: mid-flight step exceeds first and final steps.
        let firstStep = hypot(pts[0].x - start.x, pts[0].y - start.y)
        let midIdx = pts.count / 2
        let midStep = hypot(pts[midIdx].x - pts[midIdx - 1].x, pts[midIdx].y - pts[midIdx - 1].y)
        let lastStep = hypot(pts[pts.count - 1].x - pts[pts.count - 2].x, pts[pts.count - 1].y - pts[pts.count - 2].y)
        XCTAssertGreaterThan(midStep, firstStep * 2)
        XCTAssertGreaterThan(midStep, lastStep * 2)
    }

    func testFastProfileBoundsDurationAndTightensArc() {
        XCTAssertEqual(SmoothPointerPath.glideSeconds(distance: 0, fast: true), SmoothPointerPath.fastMinimumSeconds)
        let mid = SmoothPointerPath.glideSeconds(distance: 72, fast: true)
        XCTAssertGreaterThan(mid, SmoothPointerPath.fastMinimumSeconds)
        XCTAssertLessThan(mid, SmoothPointerPath.fastMaximumSeconds)
        XCTAssertEqual(SmoothPointerPath.glideSeconds(distance: 5_000, fast: true), SmoothPointerPath.fastMaximumSeconds)

        let start = SmoothPointerPath.Point(x: 0, y: 0)
        let end = SmoothPointerPath.Point(x: 500, y: 0)
        let fastArc = SmoothPointerPath.handPoints(from: start, to: end, count: 20, fast: true)
        let humanArc = SmoothPointerPath.handPoints(from: start, to: end, count: 20, fast: false)
        XCTAssertEqual(fastArc.last, end)
        XCTAssertEqual(fastArc[9].y, 20, accuracy: 0.001)
        XCTAssertLessThan(fastArc[9].y, humanArc[9].y)

        let fastWaypoints = SmoothPointerPath.waypoints(from: start, to: end, fast: true)
        let humanWaypoints = SmoothPointerPath.waypoints(from: start, to: end, fast: false)
        XCTAssertEqual(fastWaypoints.last, end)
        XCTAssertLessThan(fastWaypoints.count, humanWaypoints.count)
    }
}
