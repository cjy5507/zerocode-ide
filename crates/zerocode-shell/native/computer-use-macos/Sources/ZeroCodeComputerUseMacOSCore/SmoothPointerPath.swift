import Foundation

/// The points a human-paced pointer move passes through: eased in and out so
/// it starts and settles like a hand, not a teleport. Pure, so the schedule is
/// tested without posting an event. `steps` of 1 is the plain jump.
public enum SmoothPointerPath {
    public struct Point: Equatable, Sendable {
        public let x: Double
        public let y: Double
        public init(x: Double, y: Double) { self.x = x; self.y = y }
    }

    /// Ease-in-out share of the way for step `i` of `count`.
    public static func share(step: Int, of count: Int) -> Double {
        let t = Double(step) / Double(max(1, count))
        return 0.5 - 0.5 * cos(Double.pi * t)
    }

    /// Every intermediate point from `start` to `end`, ending exactly on `end`.
    public static func points(from start: Point, to end: Point, steps: Int) -> [Point] {
        let count = max(1, steps)
        return (1...count).map { step in
            if step == count { return end }
            let e = share(step: step, of: count)
            return Point(x: start.x + (end.x - start.x) * e, y: start.y + (end.y - start.y) * e)
        }
    }

    /// Asymmetric cubic-Bezier chord fractions and perpendicular weights whose
    /// midpoint at `t = 0.5` lands exactly on `(0.5 * chord, offset)` while
    /// producing a natural asymmetric human reach.
    public static let bezierFirstChordShare = 0.30
    public static let bezierSecondChordShare = 0.70
    public static let bezierFirstArcMultiplier = 1.6
    public static let bezierSecondArcMultiplier = 8.0 / 3.0 - 1.6
    public static let defaultDriveStepSeconds = 0.008
    public static let defaultDriveBow = 0.08
    public static let fastMinimumSeconds: Double = 0.024
    public static let fastMaximumSeconds: Double = 0.110
    public static let fastArcShare: Double = 0.04

    /// A hand's reach to `end`: the minimum-jerk pace (fast off the mark,
    /// settling smoothly on the point, the standard model of a person's arm)
    /// along a deterministic asymmetric cubic-Bezier arc. `bow` is how far the
    /// arc's middle stands off the straight line, as a share of the distance
    /// (its sign picks the side), never more than `maxBowPoints`. The last
    /// point is exactly `end`.
    public static func handPoints(from start: Point, to end: Point, steps: Int, bow: Double) -> [Point] {
        let count = max(1, steps)
        let dx = end.x - start.x
        let dy = end.y - start.y
        let distance = (dx * dx + dy * dy).squareRoot()
        let offset = distance > 0 ? max(-maxBowPoints, min(maxBowPoints, bow * distance)) : 0
        let nx = distance > 0 ? -dy / distance : 0
        let ny = distance > 0 ? dx / distance : 0
        let c1 = Point(
            x: start.x + dx * bezierFirstChordShare + nx * offset * bezierFirstArcMultiplier,
            y: start.y + dy * bezierFirstChordShare + ny * offset * bezierFirstArcMultiplier
        )
        let c2 = Point(
            x: start.x + dx * bezierSecondChordShare + nx * offset * bezierSecondArcMultiplier,
            y: start.y + dy * bezierSecondChordShare + ny * offset * bezierSecondArcMultiplier
        )
        return (1...count).map { step in
            if step == count { return end }
            let t = handShare(Double(step) / Double(count))
            let u = 1 - t
            let u2 = u * u
            let t2 = t * t
            return Point(
                x: u2 * u * start.x + 3 * u2 * t * c1.x + 3 * u * t2 * c2.x + t2 * t * end.x,
                y: u2 * u * start.y + 3 * u2 * t * c1.y + 3 * u * t2 * c2.y + t2 * t * end.y
            )
        }
    }

    /// A hand's reach to `end` selecting the default or fast arc bow.
    public static func handPoints(from start: Point, to end: Point, count: Int, fast: Bool = false) -> [Point] {
        handPoints(from: start, to: end, steps: count, bow: fast ? fastArcShare : defaultDriveBow)
    }

    /// Waypoints for a continuous foreground `--drive` glide sized by
    /// `glideSeconds(distance:fast:)`.
    public static func waypoints(
        from start: Point,
        to end: Point,
        stepIntervalSeconds: Double = defaultDriveStepSeconds,
        bow: Double? = nil,
        fast: Bool = false
    ) -> [Point] {
        let dx = end.x - start.x
        let dy = end.y - start.y
        let distance = (dx * dx + dy * dy).squareRoot()
        if distance < arrivedPoints { return [end] }
        let duration = glideSeconds(distance: distance, fast: fast)
        let stepCount = max(1, Int(ceil(duration / max(0.001, stepIntervalSeconds))))
        let effectiveBow = bow ?? (fast ? fastArcShare : defaultDriveBow)
        return handPoints(from: start, to: end, steps: stepCount, bow: effectiveBow)
    }

    /// The minimum-jerk share of the way at `fraction` of the time.
    public static func handShare(_ fraction: Double) -> Double {
        let t = min(max(fraction, 0), 1)
        return t * t * t * (10 + t * (-15 + 6 * t))
    }

    /// The farthest an arc's middle stands off its straight line, in points.
    public static let maxBowPoints = 48.0

    /// How long a hand takes to reach a point `distance` points away: longer
    /// for a longer reach, by less and less (Fitts), within agent-desktop's
    /// 90-320 ms travel (or 24-110 ms when `fast` is true). The drawn pointer
    /// takes this long; the act does not wait for it (`PointerArrival`).
    public static func glideSeconds(distance: Double, fast: Bool = false) -> Double {
        let minSeconds = fast ? fastMinimumSeconds : minGlideSeconds
        let maxSeconds = fast ? fastMaximumSeconds : maxGlideSeconds
        let perDoubling = fast ? (glideSecondsPerDoubling * 0.4) : glideSecondsPerDoubling
        let reach = minSeconds + perDoubling * log2(1 + max(0, distance) / glideTargetPoints)
        return min(maxSeconds, reach)
    }

    /// Point-to-point overload for `glideSeconds(distance:fast:)`.
    public static func glideSeconds(from start: Point, to end: Point, fast: Bool = false) -> Double {
        let dx = end.x - start.x
        let dy = end.y - start.y
        let distance = (dx * dx + dy * dy).squareRoot()
        if distance < arrivedPoints { return 0 }
        return glideSeconds(distance: distance, fast: fast)
    }

    public static let minGlideSeconds = 0.09
    public static let maxGlideSeconds = 0.32
    public static let glideSecondsPerDoubling = 0.06
    /// The size of what a hand aims at, in Fitts' sense: a control's width.
    public static let glideTargetPoints = 24.0
    /// Closer than this the pointer already stands where the act lands (a
    /// fallback acting on the same point): it does not move.
    public static let arrivedPoints = 0.5
}
