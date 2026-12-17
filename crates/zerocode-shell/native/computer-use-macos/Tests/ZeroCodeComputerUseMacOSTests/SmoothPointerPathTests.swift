import XCTest
@testable import ZeroCodeComputerUseMacOSCore

final class SmoothPointerPathTests: XCTestCase {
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
