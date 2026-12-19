import Foundation

/// A background open into an app that was already running. The app takes the
/// front as it takes the address, whatever the open asked for, and the person's
/// app goes back in front: once, and only for a short while after the open.
/// Nothing moves if anything else took the say first.
///
/// A launch of an app that was not running keeps `FrontWatch`, which watches for
/// as long as a launch may take and gives back up to three times. This watch
/// judges the front as that one does (`FrontWatch.judge`), ends at its first
/// give-back, and looks at everything again right before it.
public struct OpenBehindWatch {
    public enum End: Equatable, Sendable {
        /// The person's app went back in front, once.
        case gaveBack
        /// The watch had no say: the person chose, quit their app, or another
        /// app, open or stop came first. Also the person's app is the one opened:
        /// there is nothing to give back to.
        case stopped
        /// The bound passed with nothing to give back.
        case timedOut
    }

    /// How long the front is watched after the open. An app that was already
    /// running takes the front as it takes the address: Chrome had it by the first
    /// 50 ms sample in every run measured on v1.1.226 (11 of 11 through
    /// `open --with`, 25 of 25 samples over 2.5 s through `open -g`). A second is
    /// twenty of those samples, room for an app slower than Chrome. An app that
    /// comes forward later cannot be told from the person's own switch to it, and
    /// is left where it is.
    public static let seconds: Double = 1

    /// How often the front is looked at: the interval of the measurement.
    public static let lookEverySeconds: Double = 0.05

    private let watching: FrontWatch

    public init(original: pid_t, opened: pid_t) {
        watching = FrontWatch(original: original, launched: opened)
    }

    /// Watches until the bound, the first give-back, or the loss of the say. Every
    /// read is handed in, so a test reads no real front and sleeps no real time.
    /// `now` and `sleep` count seconds. The first look comes before any sleep, and
    /// none follows the give-back. Each look reads the front first and
    /// `superseded` last, so a move of the helper's own that put the app there is
    /// found with it.
    public func run(
        now: () -> Double,
        front: () -> pid_t?,
        originalAlive: () -> Bool,
        personChose: () -> Bool,
        superseded: () -> Bool,
        giveBack: () -> Void,
        sleep: (Double) -> Void
    ) -> End {
        guard watching.original != watching.launched else { return .stopped }
        let began = now()
        func inTime() -> Bool { now() - began < Self.seconds }
        func look() -> FrontWatch.Move {
            watching.judge(front: front(), originalAlive: originalAlive(), personChose: personChose(), superseded: superseded())
        }
        while inTime() {
            switch look() {
            case .stop:
                return .stopped
            case .keepWatching:
                break
            case .giveBack:
                // The reads of that look can take long, and the person may have
                // chosen, or the helper moved, in the meantime: all of it again,
                // and the bound, right before the move.
                switch look() {
                case .stop:
                    return .stopped
                case .keepWatching:
                    break
                case .giveBack:
                    guard inTime() else { return .timedOut }
                    giveBack()
                    return .gaveBack
                }
            }
            sleep(Self.lookEverySeconds)
        }
        return .timedOut
    }
}
