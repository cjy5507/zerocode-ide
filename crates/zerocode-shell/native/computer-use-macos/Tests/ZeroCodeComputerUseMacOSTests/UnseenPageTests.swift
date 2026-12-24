import CoreGraphics
import XCTest
@testable import ZeroCodeComputerUseMacOSCore

/// A page nobody sees tells its newest words only when it is asked.
final class UnseenPageTests: XCTestCase {
    private let display = CGRect(x: 0, y: 0, width: 1920, height: 1080)
    private let window = CGRect(x: 200, y: 160, width: 900, height: 640)

    /// A window server's row, as it stands over another window.
    private func row(_ frame: CGRect, layer: Int = 0, alpha: Double = 1) -> [String: Any] {
        [kCGWindowLayer as String: layer, kCGWindowAlpha as String: alpha, kCGWindowBounds as String: frame.dictionaryRepresentation as! [String: Any]]
    }

    func testAWindowIsUnseenOnlyWhenNothingOfItIsLeft() {
        let left = CGRect(x: 0, y: 0, width: 700, height: 1080), right = CGRect(x: 700, y: 0, width: 1220, height: 1080)
        XCTAssertTrue(UnseenPage.isUnseen(window, above: [row(window)], displays: [display]), "one at the same frame")
        XCTAssertTrue(UnseenPage.isUnseen(window, above: [row(left), row(right)], displays: [display]), "two that meet over it")
        XCTAssertFalse(UnseenPage.isUnseen(window, above: [], displays: [display]))
        XCTAssertFalse(UnseenPage.isUnseen(window, above: [row(left)], displays: [display]), "half of it shows")
        XCTAssertFalse(UnseenPage.isUnseen(window, above: [row(window.insetBy(dx: 1, dy: 0))], displays: [display]), "a line of it shows")
    }

    /// The Dock keeps a row as large as the display above every window, and the
    /// window in front of all is still seen.
    func testTheSystemsOwnSurfacesHideNothing() {
        XCTAssertFalse(UnseenPage.isUnseen(window, above: [row(display, layer: 20)], displays: [display]))
        XCTAssertFalse(UnseenPage.isUnseen(window, above: [row(display, alpha: 0)], displays: [display]))
        XCTAssertTrue(UnseenPage.isUnseen(window, above: [row(display, layer: 20), row(window)], displays: [display]))
    }

    func testOnlyThePartOnADisplayCanBeSeen() {
        let hanging = window.offsetBy(dx: 1200, dy: 0), beside = CGRect(x: 1920, y: 0, width: 1920, height: 1080)
        let edge = hanging.intersection(display)
        XCTAssertTrue(UnseenPage.isUnseen(hanging, above: [row(edge)], displays: [display]), "the rest is past the display's edge")
        XCTAssertFalse(UnseenPage.isUnseen(hanging, above: [row(edge)], displays: [display, beside]), "the rest stands on the next display")
        XCTAssertTrue(UnseenPage.isUnseen(window.offsetBy(dx: 5000, dy: 0), above: [], displays: [display]))
    }

    /// The look asks before it reads, asks only a page of Chromium's in a window
    /// nobody sees, and does nothing else to it.
    func testALookAsksTheUnseenPageBeforeItReads() throws {
        let source = try String(
            contentsOf: URL(fileURLWithPath: #filePath).deletingLastPathComponent()
                .appendingPathComponent("../../Sources/ZeroCodeComputerUseMacOS/main.swift").standardized,
            encoding: .utf8
        )
        let start = try XCTUnwrap(source.range(of: "private func buildSnapshot("))
        let end = try XCTUnwrap(source.range(of: "private func renderSnapshot(", range: start.upperBound..<source.endIndex))
        let build = String(source[start.lowerBound..<end.lowerBound])
        let known = try XCTUnwrap(build.range(of: "askUnseenPages(known, in: capture)")), read = try XCTUnwrap(build.range(of: "WebTreeSettling.settle("))
        XCTAssertLessThan(known.lowerBound, read.lowerBound)
        let met = try XCTUnwrap(build.range(of: "askUnseenPages(new, in: capture)", range: read.upperBound..<build.endIndex))
        XCTAssertTrue(build[met.upperBound...].contains("return walk()"), "another page than the last look's is asked once met, and read again")
        let from = try XCTUnwrap(source.range(of: "private func askUnseenPages("))
        let to = try XCTUnwrap(source.range(of: "\n    }\n", range: from.upperBound..<source.endIndex))
        let ask = source[from.lowerBound..<to.lowerBound]
        XCTAssertEqual(ask.components(separatedBy: "AXUIElementPerformAction(").count, 2)
        for part in ["isUnseen(window)", "stringAttribute($0, UnseenPage.chromiumMark) != nil", "UnseenPage.ask as CFString"] { XCTAssertTrue(ask.contains(part), part) }
    }
}
