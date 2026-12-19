import Foundation

/// What a watch of the front stands on. A count moves each time the helper brings
/// an app or window forward on purpose, and each time an open begins; the
/// operator's stop revision rides beside it. A watch keeps the `Standing` it began
/// at, and once the standing now differs, what is in front is no longer its to move:
/// the helper put it there, or a newer open owns it, or the operator said stop.
///
/// A mover calls `advance` before it moves anything, so a watch that sees the
/// front change always finds the count changed too.
public final class FrontEpoch: @unchecked Sendable {
    public struct Standing: Equatable, Sendable {
        public let epoch: UInt64
        /// The ledger's stop revision while it runs; nil while it stands stopped.
        public let stopRevision: UInt64?

        /// Whether a watch that began at `self` still has its say at `now`. One
        /// that began while the ledger stood stopped never had any: there is no
        /// revision to compare, and nothing the operator refused may be undone.
        public func holds(_ now: Standing) -> Bool {
            stopRevision != nil && self == now
        }
    }

    private let lock = NSLock()
    private var epoch: UInt64 = 0

    public init() {}

    /// The helper is about to bring an app or window forward by itself.
    public func advance() {
        lock.lock()
        epoch &+= 1
        lock.unlock()
    }

    /// A watch begins, and takes the say from every one that began before it.
    public func begin(stopRevision: UInt64?) -> Standing {
        lock.lock()
        defer { lock.unlock() }
        epoch &+= 1
        return Standing(epoch: epoch, stopRevision: stopRevision)
    }

    public func standing(stopRevision: UInt64?) -> Standing {
        lock.lock()
        defer { lock.unlock() }
        return Standing(epoch: epoch, stopRevision: stopRevision)
    }
}
