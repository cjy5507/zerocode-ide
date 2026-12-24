import CoreGraphics
import Foundation

/// A control whose place another window of its own app stands over. macOS
/// answers what stands at a point for a whole app alone, so it answers with
/// the window in front; an accessibility action needs none. The control is
/// pressed where it is once every window over it is an ordinary one and its
/// own window, read down to the point, has it on top.
public enum CoveredPress {
    /// How many of a window's elements are asked about one point, and how deep.
    public static let mostAsked = 1_200
    public static let deepest = 128

    /// The app's windows over `point` in front of `target`, from the window
    /// server's rows, front to back; nil when they do not hold the target, or
    /// one before it does not say where it is.
    public static func over(_ point: CGPoint, target: CGWindowID, app: Int32, rows: [[String: Any]]) -> [CGWindowID]? {
        var over: [CGWindowID] = []
        for row in rows where row[kCGWindowOwnerPID as String] as? Int32 == app {
            guard let number = row[kCGWindowNumber as String] as? UInt32 else { return nil }
            if number == target { return over }
            guard let bounds = row[kCGWindowBounds as String] as? [String: Any],
                  let frame = CGRect(dictionaryRepresentation: bounds as CFDictionary) else { return nil }
            if frame.contains(point), (row[kCGWindowAlpha as String] as? Double ?? 1) > 0 { over.append(number) }
        }
        return nil
    }

    /// A window a person works in: not a dialog, a panel or a menu, nor one
    /// that keeps its app waiting for an answer.
    public static func ordinary(subrole: String?, modal: Bool?) -> Bool {
        subrole == "AXStandardWindow" && modal == false
    }

    /// An element that says it is a dialog or a sheet: what it stands over is
    /// covered by its blank parts too.
    public static func covers(role: String?, subrole: String?) -> Bool {
        ["AXSheet", "AXPopover"].contains(role ?? "")
            || ["AXApplicationDialog", "AXApplicationAlertDialog", "AXDialog"].contains(subrole ?? "")
    }

    /// The one of a window's `dialogs` at a point that what is on top there is
    /// not in: a page may draw a dialog over what its tree tells after it, and
    /// the tree does not say so.
    public static func dialog<Node>(
        over top: Node, of dialogs: [Node], parent: (Node) -> Node?, same: (Node, Node) -> Bool
    ) -> Node? {
        dialogs.first { !MarkPin.reaches(top, $0, within: deepest, parent: parent, same: same) }
    }

    /// What stands at a point inside one window, down its own tree: of an
    /// element's children that hold the point, the last with something deeper
    /// there, else the last. It is how Chromium answers for a point its page
    /// has not answered yet (`BrowserAccessibility::ApproximateHitTest`), but
    /// that one that `covers` hides what comes before it, whatever is in it
    /// there. Nil when that is not known: an element did not say where it is or
    /// what it holds, or the window is too long or too deep to ask through.
    public static func topmost<Node>(
        in window: Node, holds: (Node) -> Bool?, children: (Node) -> [Node]?, covers: (Node) -> Bool
    ) -> Node? {
        var asked = 0
        func under(_ node: Node, _ depth: Int) -> (node: Node, deeper: Bool)? {
            guard depth < deepest, let inside = children(node) else { return nil }
            var last: Node?
            for child in inside.reversed() {
                asked += 1
                guard asked <= mostAsked, let there = holds(child) else { return nil }
                guard there else { continue }
                guard let found = under(child, depth + 1) else { return nil }
                if found.deeper { return (found.node, true) }
                if covers(child) { return (last ?? child, true) }
                last = last ?? child
            }
            guard let last else { return (node, false) }
            return (last, true)
        }
        return under(window, 0)?.node
    }
}
