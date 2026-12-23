import CoreGraphics
import Foundation
import ZeroCodeComputerUseMacOSCore

/// A PID can be reused. Names, bundle identifiers and aliases are resolved
/// before lookup, never used as evidence that two processes are the same.
struct WindowOwner: Equatable {
    let pid: pid_t
    let started: UInt64

    static func live(_ pid: pid_t) -> WindowOwner? {
        guard let started = ProcessStart.of(pid) else { return nil }
        return WindowOwner(pid: pid, started: started)
    }

    /// Verify the owner the caller reserved before waiting. Never resolve
    /// an old group into a new process with the same name or PID.
    static func requireReservation(_ expected: JSONValue, current: WindowOwner?,
                                   live: (pid_t) -> WindowOwner? = WindowOwner.live) throws {
        guard let current, case let .object(pin) = expected,
              pin["pid"]?.number == Double(current.pid),
              pin["started"]?.number.flatMap(UInt64.init(exactly:)) == current.started,
              live(current.pid) == current else {
            throw ProviderError.coded("window_stale", "the reserved app restarted or changed while waiting")
        }
    }

    /// A lookup by number can also return a hidden window. Reuse the
    /// server filter for a fresh observation and require explicit presence.
    func visibleBounds(windowId: CGWindowID, in rows: [[String: Any]]) -> CGRect? {
        guard let row = rows.first, row[kCGWindowIsOnscreen as String] as? Bool == true,
              let window = WindowList.candidates(infos: [row], pid: pid).first,
              window.windowId == windowId else { return nil }
        return window.bounds
    }
}

/// Only an actual window is cached. Resolve a position or the app's focus
/// against the current window list before taking the cache lock.
struct WindowSnapshotKey: Equatable {
    let namespace: String
    let owner: WindowOwner
    let windowId: CGWindowID

    static func indexed(_ index: Int, in candidates: [WindowCandidate]) -> WindowCandidate? {
        let windows = candidates.filter { $0.layer == 0 }
        return windows.indices.contains(index) ? windows[index] : nil
    }

    static func selection(
        namespace: String, owner: WindowOwner, id: CGWindowID?, index: Int?,
        candidates: () -> [WindowCandidate], focused: () -> CGWindowID?
    ) -> WindowSnapshotKey? {
        let selected: CGWindowID?
        if let id {
            guard index == nil else { return nil }
            selected = id
        } else if let index {
            selected = indexed(index, in: candidates())?.windowId
        } else {
            selected = focused()
        }
        guard let selected, selected != 0 else { return nil }
        return WindowSnapshotKey(namespace: namespace, owner: owner, windowId: selected)
    }
}

/// One copy per window, oldest first. The cache policy bounds this list.
struct WindowSnapshotCache<Value> {
    private struct Entry {
        let key: WindowSnapshotKey
        let value: Value
        let createdAt: Date
    }
    private var entries: [Entry] = []

    mutating func remember(_ value: Value, for key: WindowSnapshotKey, now: Date = Date()) {
        entries.removeAll { $0.key == key }
        entries.append(Entry(key: key, value: value, createdAt: now))
        prune(now)
    }

    mutating func lookup(_ key: WindowSnapshotKey, now: Date = Date()) -> Value? {
        prune(now)
        return entries.last { $0.key == key }?.value
    }

    private mutating func prune(_ now: Date) {
        while let oldest = entries.first,
              ComputerSnapshotCachePolicy.shouldPrune(entryCount: entries.count, createdAt: oldest.createdAt, now: now) {
            entries.removeFirst()
        }
    }
}

/// The window the helper actually captured. Coordinates stay in screen
/// points, including fractional origins and displays left of the main one.
struct OCRWindowTarget: Equatable {
    let owner: WindowOwner
    let id: CGWindowID
    let bounds: CGRect

    var recipient: SyntheticMouseClickDelivery.Recipient {
        .init(ownerPID: owner.pid, windowID: id)
    }

    var answer: [String: Any] {
        ["id": Int(id), "pid": Int(owner.pid), "started": owner.started,
         "x": bounds.origin.x, "y": bounds.origin.y, "width": bounds.width, "height": bounds.height]
    }

    static var stale: ProviderError {
        .coded("window_stale", "the OCR window or its position cannot be verified. Look again before pressing")
    }

    /// An ordinary desktop click has no window. A partial window request,
    /// including a borrow from an older caller, must never become one.
    static func requested(_ params: [String: JSONValue]) throws -> OCRWindowTarget? {
        guard params["ocrWindow"] != nil || params["ocrLine"] != nil || params["borrowApp"] != nil ||
              params["windowId"] != nil || params["windowIndex"] != nil else { return nil }
        guard params["background"]?.bool != true, params["mayBorrowDesktop"]?.bool == true else {
            throw ProviderError.coded("requires_foreground", "an OCR click requires explicit desktop input")
        }
        guard case let .object(window)? = params["ocrWindow"],
              let query = params["borrowApp"]?.string, !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              params["app"] == nil, params["windowIndex"] == nil,
              params["confirmed"] == nil || params["confirmed"]?.bool != nil,
              params["confirmed"]?.bool != true || params["ocrLine"] != nil,
              params["confirmedTarget"] == nil || (params["confirmed"]?.bool == true && params["confirmedTarget"]?.string?.isEmpty == false),
              let id = window["id"]?.number.flatMap(CGWindowID.init(exactly:)), id != 0,
              params["windowId"]?.number == Double(id),
              let pid = window["pid"]?.number.flatMap(pid_t.init(exactly:)), pid > 0,
              let started = window["started"]?.number.flatMap(UInt64.init(exactly:)),
              started > 0, started < (UInt64(1) << (Double.significandBitCount + 1)),
              let x = window["x"]?.number, let y = window["y"]?.number,
              let width = window["width"]?.number, let height = window["height"]?.number,
              width > 0, height > 0, [x, y, x + width, y + height].allSatisfy(\.isFinite)
        else { throw stale }
        let bounds = CGRect(x: x, y: y, width: width, height: height)
        let point = try desktopPoint(params, "x", "y")
        guard bounds.contains(point) else { throw stale }
        return OCRWindowTarget(owner: WindowOwner(pid: pid, started: started), id: id, bounds: bounds)
    }

    func requireCapture(owner current: WindowOwner?, frame: CGRect?) throws {
        guard id != 0, current == owner, frame == bounds else { throw Self.stale }
    }

    /// An approval for words on the screen is bound to their original box,
    /// even when the press itself was offset from its centre. An AX label
    /// alone cannot prove that the same row is still there.
    func requireConfirmedContent(
        _ params: [String: JSONValue], read: () throws -> [RecognizedLine]
    ) throws {
        guard params["confirmed"]?.bool == true else { return }
        func pin(_ fields: [String: JSONValue], text: String?) throws -> PixelTextPin {
            guard let text, let x = fields["x"]?.number, let y = fields["y"]?.number,
                  let width = fields["width"]?.number, let height = fields["height"]?.number else { throw Self.stale }
            let pin = PixelTextPin(text: text, frame: CGRect(x: x, y: y, width: width, height: height),
                                   window: bounds, tolerance: 0, minimumConfidence: 0)
            guard pin.windowStands(bounds) else { throw Self.stale }
            return pin
        }
        guard case let .object(line)? = params["ocrLine"],
              let dx = line["dx"]?.number, let dy = line["dy"]?.number else { throw Self.stale }
        let approved = try pin(line, text: params["label"]?.string)
        guard params["x"]?.number == Double(approved.frame.midX) + dx,
              params["y"]?.number == Double(approved.frame.midY) + dy else { throw Self.stale }
        var required = [approved]
        if let anchor = line["anchor"] {
            guard case let .object(fields) = anchor else { throw Self.stale }
            required.append(try pin(fields, text: fields["text"]?.string))
        }
        let current = try read()
        guard required.allSatisfy({ $0.holds(lines: current, window: bounds) }) else {
            throw ProviderError.coded("element_not_found", "the approved OCR text or its position changed. Look again before pressing")
        }
    }

    /// A helper-requested confirmation also binds the words it was asked by.
    func requireApproval(_ approved: String?, label: @autoclosure () -> String?) throws {
        if let approved, label()?.trimmingCharacters(in: .whitespacesAndNewlines) != approved {
            throw ProviderError.coded("element_not_found", "the approved label changed. Look again before pressing")
        }
    }

    /// AX proves both focus and the hit. The server must independently
    /// show the same window first at the point, at the exact captured frame.
    func requireRecipient(
        at point: CGPoint, owner current: WindowOwner?,
        observed: SyntheticMouseClickDelivery.RecipientObservation,
        rows: [[String: Any]], displays: [CGRect]
    ) throws {
        guard current == owner, bounds.contains(point) else { throw Self.stale }
        guard observed == .focused(recipient) else {
            throw ProviderError.coded("window_not_focused", "focus or the click point no longer belongs to the OCR window. Look again")
        }
        for row in rows {
            guard let raw = row[kCGWindowBounds as String] as? NSDictionary,
                  let frame = CGRect(dictionaryRepresentation: raw) else { throw Self.stale }
            guard frame.contains(point) else { continue }
            guard let layer = row[kCGWindowLayer as String] as? Int,
                  let alpha = row[kCGWindowAlpha as String] as? CGFloat else { throw Self.stale }
            guard layer >= 0, alpha > 0 else { continue }
            let name = row[kCGWindowOwnerName as String] as? String ?? ""
            if DesktopPointerPicture.isPointerPicture(layer: layer, ownerName: name, bounds: frame) { continue }
            // Only the transparent background of the system overlay can
            // be skipped: an icon would have failed the AX hit above.
            if DesktopOverlay.isOverlay(layer: layer, bounds: frame, displays: displays) { continue }
            guard row[kCGWindowNumber as String] as? CGWindowID == id,
                  row[kCGWindowOwnerPID as String] as? pid_t == owner.pid else {
                throw ProviderError.coded("covered", "another window covers the OCR point. Look again before pressing")
            }
            guard owner.visibleBounds(windowId: id, in: [row]) == bounds else { throw Self.stale }
            return
        }
        throw Self.stale
    }
}

/// Check the recipient before moving and before each button-down. A
/// release of an already posted press always goes through the same hand.
func deliverDesktopClick(
    at point: CGPoint, button: MouseButtonSelection, count: Int, flags: UInt64,
    post: (HandEvent) throws -> Void, beforeSend: () throws -> Void
) throws {
    func send(_ kind: HandEvent.Kind) throws {
        let event = HandEvent(kind, x: point.x, y: point.y, flags: flags)
        if event.letsGo == nil { try beforeSend() }
        try post(event)
    }
    try send(.pointerMove)
    for state in 1...max(1, count) {
        try send(.buttonDown(button, clickState: Int64(state)))
        try send(.buttonUp(button, clickState: Int64(state)))
    }
}
