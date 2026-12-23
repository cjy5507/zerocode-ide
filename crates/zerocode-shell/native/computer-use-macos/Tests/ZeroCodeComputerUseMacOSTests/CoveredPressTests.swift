import CoreGraphics
import XCTest
import ZeroCodeComputerUseMacOSCore

/// A control another window of its own app stands over is pressed where it is,
/// once its own window says it is on top there: only behind ordinary windows,
/// and never on a window read in part.
final class CoveredPressTests: XCTestCase {
    /// One element of a window: its place, and what is inside it. Nil for
    /// either is an app that did not say.
    private final class Shown {
        let name: String
        let frame: CGRect?
        let inside: [Shown]?
        init(_ name: String, _ frame: CGRect?, _ inside: [Shown]? = []) { self.name = name; self.frame = frame; self.inside = inside }
    }

    private let window = CGRect(x: 0, y: 0, width: 800, height: 600)
    private let place = CGRect(x: 100, y: 100, width: 80, height: 30)
    private let point = CGPoint(x: 140, y: 115)

    private func topmost(_ window: Shown, asked: ((Shown) -> Void)? = nil) -> String? {
        CoveredPress.topmost(in: window, holds: { [point] in asked?($0); return $0.frame?.contains(point) }, children: { $0.inside })?.name
    }

    func testAControlDeepInItsWindowIsWhatStandsThere() {
        let words = Shown("words", place.insetBy(dx: 10, dy: 5))
        let form = Shown("form", CGRect(x: 50, y: 50, width: 400, height: 300), [Shown("other", CGRect(x: 100, y: 200, width: 80, height: 30)), Shown("button", place, [words])])
        XCTAssertEqual(topmost(Shown("window", window, [form, Shown("footer", CGRect(x: 0, y: 550, width: 800, height: 50))])), "words")
        XCTAssertEqual(topmost(Shown("window", window, [Shown("footer", CGRect(x: 0, y: 550, width: 800, height: 50))])), "window")
    }

    /// A dialog drawn in the page over the control comes after it in the tree
    /// and has something at the point: it stands there, not the control.
    func testADialogOfItsOwnWindowStandsOverTheControl() {
        let form = Shown("form", window, [Shown("button", place)])
        let dialog = Shown("dialog", CGRect(x: 60, y: 60, width: 500, height: 400), [Shown("question", CGRect(x: 80, y: 90, width: 300, height: 60))])
        XCTAssertEqual(topmost(Shown("window", window, [form, dialog])), "question")
    }

    /// Two rows of buttons whose boxes overlap: the one with something at the
    /// point is what stands there, whichever comes last.
    func testABoxWithNothingAtThePointDoesNotHideWhatStandsUnderIt() {
        let first = Shown("first", window, [Shown("button", place)])
        let second = Shown("second", window, [Shown("elsewhere", CGRect(x: 500, y: 500, width: 80, height: 30))])
        XCTAssertEqual(topmost(Shown("window", window, [first, second])), "button")
        XCTAssertEqual(topmost(Shown("window", window, [second, first])), "button")
    }

    func testAnAppThatDoesNotSayLeavesThePlaceUnknown() {
        let button = Shown("button", place)
        XCTAssertNil(topmost(Shown("window", window, [button, Shown("silent", nil)])), "an element after the control would not say where it is")
        XCTAssertNil(topmost(Shown("window", window, [button, Shown("shut", window, nil)])), "nor another what is inside it")
        XCTAssertNil(topmost(Shown("window", window, nil)))
    }

    func testAWindowTooLongOrTooDeepLeavesThePlaceUnknown() {
        let rows = (0..<CoveredPress.mostAsked).map { Shown("row \($0)", CGRect(x: 0, y: 700 + 30 * CGFloat($0), width: 800, height: 30)) }
        var asked = 0
        XCTAssertNil(topmost(Shown("window", window, [Shown("button", place)] + rows), asked: { _ in asked += 1 }))
        XCTAssertLessThanOrEqual(asked, CoveredPress.mostAsked)
        XCTAssertEqual(topmost(Shown("window", window, [Shown("button", place)] + rows.dropFirst())), "button", "one fewer is read to the end")
        var deep = Shown("button", place)
        for level in 0..<CoveredPress.deepest { deep = Shown("box \(level)", window, [deep]) }
        XCTAssertNil(topmost(Shown("window", window, [deep])))
    }

    private func row(_ number: UInt32, app: Int32 = 7, _ frame: CGRect, alpha: Double = 1) -> [String: Any] {
        [kCGWindowNumber as String: number, kCGWindowOwnerPID as String: app, kCGWindowAlpha as String: alpha,
         kCGWindowBounds as String: ["X": frame.minX, "Y": frame.minY, "Width": frame.width, "Height": frame.height]]
    }

    /// The window server's rows come front to back.
    func testOnlyTheAppsOwnWindowsInFrontOfTheTargetStandOverThePoint() {
        let aside = CGRect(x: 400, y: 0, width: 400, height: 600)
        let rows = [row(1, app: 9, window), row(2, window), row(3, window, alpha: 0), row(4, aside), row(5, window), row(6, window)]
        XCTAssertEqual(CoveredPress.over(point, target: 5, app: 7, rows: rows), [2])
        XCTAssertEqual(CoveredPress.over(point, target: 2, app: 7, rows: rows), [], "nothing of its app stands over the window in front")
        XCTAssertNil(CoveredPress.over(point, target: 8, app: 7, rows: rows), "a window that is not on the screen is not known")
        let unplaced: [String: Any] = [kCGWindowNumber as String: UInt32(4), kCGWindowOwnerPID as String: Int32(7)]
        XCTAssertNil(CoveredPress.over(point, target: 5, app: 7, rows: [unplaced] + rows), "nor is what stands over one, when a window before it does not say where it is")
    }

    /// A dialog, a panel or a window that waits for an answer is no ordinary
    /// window: what it stands over is not pressed around it.
    func testOnlyAnOrdinaryWindowMayStandOverAPressedControl() {
        XCTAssertTrue(CoveredPress.ordinary(subrole: "AXStandardWindow", modal: false))
        for subrole in ["AXDialog", "AXSystemDialog", "AXFloatingWindow", "AXUnknown", nil] {
            XCTAssertFalse(CoveredPress.ordinary(subrole: subrole, modal: false), subrole ?? "none")
        }
        XCTAssertFalse(CoveredPress.ordinary(subrole: "AXStandardWindow", modal: true))
        XCTAssertFalse(CoveredPress.ordinary(subrole: "AXStandardWindow", modal: nil), "a window that did not say is not known to be one")
    }

    private func body(of function: String, in source: String) throws -> Substring {
        let start = try XCTUnwrap(source.range(of: function), function)
        let end = try XCTUnwrap(source.range(of: "\n    }\n", range: start.upperBound..<source.endIndex), function)
        return source[start.upperBound..<end.lowerBound]
    }

    /// Only an act of the control's own goes behind a window: a click sent to
    /// a window, a key, a scroll and the front hand are refused as they were,
    /// and nothing on this road moves a window or brings one forward.
    func testOnlyAnActOfTheControlsOwnGoesBehindAWindow() throws {
        let source = try String(
            contentsOf: URL(fileURLWithPath: #filePath).deletingLastPathComponent()
                .appendingPathComponent("../../Sources/ZeroCodeComputerUseMacOS/main.swift").standardized,
            encoding: .utf8
        )
        let reachable = try body(of: "private func requireReachable(", in: source)
        XCTAssertEqual(source.components(separatedBy: "ownAct: true)").count - 1, 2)
        XCTAssertEqual(reachable.components(separatedBy: "ownAct: true)").count - 1, 2, "where it stands, and where its list brought it")
        let onTop = try body(of: "private func requireOnTop(", in: source)
        let asItWas = try XCTUnwrap(onTop.range(of: "if MarkPin.onTop(hit: hit"))
        let behind = try XCTUnwrap(onTop.range(of: "if ownAct, let own = topmostInItsWindow(at: point, in: snapshot) {"))
        XCTAssertLessThan(asItWas.lowerBound, behind.lowerBound, "a control on top is judged as before")
        let own = try body(of: "private func topmostInItsWindow(at point: CGPoint, in snapshot: Snapshot) -> AXUIElement? {", in: source)
        for step in ["CoveredPress.over(point, target: snapshot.windowId, app: snapshot.app.pid, rows: rows)", "!over.isEmpty", "CoveredPress.ordinary(", "CoveredPress.topmost("] {
            XCTAssertTrue(own.contains(step), step)
        }
        for word in ["AXUIElementPerformAction", "AXUIElementSetAttributeValue", "activate", "kAXRaiseAction"] {
            XCTAssertFalse(own.contains(word), "it reads, and moves nothing: \(word)")
        }
    }
}
