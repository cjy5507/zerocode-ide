import XCTest

/// CU slowness 11-20 (t-121376): Chrome publishes no `AXWindowNumber`, so two
/// of its windows at one frame and one title could not be told apart, and
/// every act that named either — a window focus, move or resize, and every
/// look or press with its window ID — was refused. Both places that pick a
/// window by its frame hand the pick the accessibility library's own link to
/// the window server, which the pick asks only when frames are shared; a
/// window's own number stays the one it publishes.
final class WindowNumberSourceTests: XCTestCase {
    func testBothPicksByFrameAreHandedTheLibrarysLink() throws {
        let source = try helperSource()
        let looks = try body(of: source, from: "private func matchingWindow(", to: "private func recoverWindow(")
        XCTAssertTrue(
            looks.contains("DesktopWindowPick.pick(target: capture.windowId, targetBounds: capture.bounds, targetTitle: capture.title, windows: rows, linked: { WindowServerNumber.of(windows[$0]) })"),
            "a look or a press with a window ID tells windows at one frame apart by the link")
        let acts = try body(of: source, from: "static func element(windowId: CGWindowID)", to: "static func act(params:")
        XCTAssertTrue(
            acts.contains("DesktopWindowPick.pick(target: windowId, targetBounds: targetBounds, targetTitle: targetTitle, windows: rows, linked: { WindowServerNumber.of(windows[$0]) })"),
            "a window focus, move or resize tells windows at one frame apart by the link")
    }

    func testAWindowsOwnNumberIsStillOnlyTheOneItPublishes() throws {
        let source = try helperSource()
        let own = try body(of: source, from: "private func windowNumber(_ element: AXUIElement) -> CGWindowID? {", to: "private enum WindowServerNumber {")
        XCTAssertTrue(own.contains("numberAttribute(element, \"AXWindowNumber\")"))
        XCTAssertFalse(
            own.contains("WindowServerNumber"),
            "the click recipients and every other reader of a window's number read the published one as before")
        XCTAssertEqual(
            source.components(separatedBy: "WindowServerNumber.of(").count - 1, 8,
            "asked by the two picks, the one rule that names a window (`identifiedWindowNumber`), the twin check, the recovery, the kind of every window that stands over a control (`topmostInItsWindow`), and the two refusals' naming of another window of the app (over a control, or at a background point) alone")
    }

    /// t-202069: a field's window, and the window an act that names none is
    /// for, are only told among the app's own windows in the list, so both ask
    /// the one rule. Two browser windows at one frame had every entry into
    /// either refused.
    func testTheSitesThatOnlyNameAWindowAskTheRule() throws {
        let source = try helperSource()
        let rule = try body(of: source, from: "private func identifiedWindowNumber(", to: "\n}\n")
        for part in ["DesktopWindowPick.number(", "published: windowNumber(window)", "frame: { absoluteFrame(window) }", "linked: { WindowServerNumber.of(window) }"] {
            XCTAssertTrue(rule.contains(part), part)
        }
        let field = try body(of: source, from: "private func requireValueWindow(", to: "\n    }\n")
        XCTAssertTrue(field.contains("identifiedWindowNumber(of: snapshot.axWindow)"), "the window a value is written in")
        let kept = try body(of: source, from: "private func cachedSnapshot(", to: "\n    }\n")
        XCTAssertTrue(kept.contains("identifiedWindowNumber(of: focus)"), "the window whose kept look an act that names none is for")
        XCTAssertEqual(source.components(separatedBy: "identifiedWindowNumber(of: ").count - 1, 2, "no other site asks it")
    }

    /// The link says which window an element belongs to. It says nothing about
    /// which window takes a key or a click, so no proof of that asks it: each
    /// of these refuses two windows at one frame, or tells them by the element
    /// itself, as it did before (t-202069).
    func testNoProofOfWhoTakesAKeyOrAClickAsksTheLink() throws {
        let source = try helperSource()
        for (proof, end) in [
            ("private func focusedSyntheticClickRecipient(", "\n}\n"),
            ("private func hitTestSyntheticClickRecipient(", "\n}\n"),
            ("private func currentSyntheticClickRecipient(", "\n}\n"),
            ("private func uniqueWindowAtFrame(", "\n}\n"),
            ("private func isTargetWindowFocused(", "\n}\n"),
            ("static func focusedWindowId(", "\n    }\n"),
            ("private func requireBackgroundFocus(", "\n    }\n"),
            ("private func requireBackgroundKeyboard(", "\n    }\n"),
        ] {
            let asked = try body(of: source, from: proof, to: end)
            XCTAssertFalse(asked.contains("WindowServerNumber"), proof)
            XCTAssertFalse(asked.contains("identifiedWindowNumber"), proof)
        }
        // A guarded key's field may stand in one of two such windows now. The
        // key still goes only where the app's own focus is that very element.
        let guarded = try body(of: source, from: "private func requireGuardedKeyPrecondition(", to: "private func pressKey(params:")
        let named = try XCTUnwrap(guarded.range(of: "try requireValueWindow(snapshotRecord, in: snapshot)"))
        let receiver = try XCTUnwrap(guarded.range(of: "let liveFocus = try currentVerifiedFocus()"))
        let same = try XCTUnwrap(guarded.range(of: "guard CFEqual(liveFocus, snapshotRecord.element) else {"))
        XCTAssertLessThan(named.lowerBound, receiver.lowerBound)
        XCTAssertLessThan(receiver.lowerBound, same.lowerBound)
        XCTAssertTrue(guarded.contains("try requireBackgroundFocus(actual, in: snapshot)"))
        XCTAssertTrue(guarded.contains("try requireTargetWindowFocused(snapshot, restoreWindowRequested: false)"))
    }

    /// Once two windows at one frame are told apart, a look or a press can
    /// name the one behind. The keyboard's focus proof reads frames, so the
    /// twin in front would pass it and take the keys: a twin known to be
    /// another window is not the target, and the recovery raises the window
    /// the target is, not the first at its frame.
    func testTheFocusProofsNeverTakeATwinForTheTarget() throws {
        let source = try helperSource()
        let focused = try body(of: source, from: "private func isTargetWindowFocused(_ snapshot: Snapshot) -> Bool {", to: "private func isTwinOfTarget(")
        let looked = try XCTUnwrap(
            focused.range(of: "switch lookedWindow(of: snapshot) {"),
            "the look's own window says which window the target is")
        let other = try XCTUnwrap(
            focused.range(of: "case let .window(looked):\n        if !CFEqual(focusedWindow, looked), !belongs(focusedWindow, to: looked) {\n            return false"),
            "any window that is not the look's own or one of its own is another, whatever its size (t-121748, t-122045)")
        let unreadable = try XCTUnwrap(
            focused.range(of: "case .unreadable, .absent:\n        return false"),
            "a look whose window cannot be read now, or whose tree read nothing, is refused (t-122045, t-122428)")
        let overlap = try XCTUnwrap(focused.range(of: "let intersection = frame.intersection(snapshot.windowBounds)"))
        XCTAssertLessThan(looked.lowerBound, other.lowerBound)
        XCTAssertLessThan(other.lowerBound, unreadable.lowerBound)
        XCTAssertLessThan(unreadable.lowerBound, overlap.lowerBound, "another window is ruled out before the frames are compared")
        XCTAssertFalse(focused.contains("isAnotherWindowOver"), "no size decides which window the target is")
        let proof = try body(of: source, from: "private func isTargetWindowFocused(_ snapshot: Snapshot) -> Bool {", to: "private enum LookedWindow {")
        XCTAssertFalse(
            proof.contains("isTwinOfTarget(focusedWindow"),
            "the number-only twin check misses a window stacked off the target; the focus proof never falls back to it")
        let own = try body(of: source, from: "private func belongs(_ window: AXUIElement, to looked: AXUIElement) -> Bool {", to: "private func isTwinOfTarget(")
        XCTAssertTrue(own.contains("copyElement(current, kAXParentAttribute as String)"), "one of its own: a parent reaches the looked window")
        XCTAssertTrue(own.contains("if CFEqual(parent, looked) { return true }"))
        let reading = try body(of: source, from: "private func lookedWindow(of snapshot: Snapshot) -> LookedWindow {", to: "private func belongs(")
        XCTAssertTrue(reading.contains("else { return .absent }"), "no root: the look's tree read no element")
        XCTAssertTrue(reading.contains("containingWindow(root).map(LookedWindow.window) ?? .unreadable"), "a root whose window cannot be read now")
        let check = try body(of: source, from: "private func isTwinOfTarget(", to: "private enum AXElementProbe {")
        XCTAssertTrue(check.contains("number: windowNumber(window) ?? WindowServerNumber.of(window)"))
        XCTAssertTrue(check.contains("DesktopWindowPick.isAnotherAtTheSameFrame("))
        let matches = try body(of: source, from: "private func windowMatchesCapture(", to: "private func windowFramesMatch(")
        let twinMatch = try XCTUnwrap(matches.range(of: "isTwinOfTarget(window, frame: frame, target: windowId, targetBounds: windowBounds)"))
        let frameMatch = try XCTUnwrap(matches.range(of: "return windowFramesMatch(frame, windowBounds)"))
        XCTAssertLessThan(twinMatch.lowerBound, frameMatch.lowerBound)
        let recovery = try body(of: source, from: "private func recoverWindow(", to: "private func frontPidNow()")
        XCTAssertTrue(recovery.contains("windows().first { windowNumber($0) == targetId } ?? windows().first { WindowServerNumber.of($0) == targetId }"))
    }

    func testTheLibrarysLookupIsFoundAtRunTimeSoAHelperWithoutItStillStarts() throws {
        let source = try helperSource()
        XCTAssertTrue(source.contains("dlsym(UnsafeMutableRawPointer(bitPattern: -2), \"_AXUIElementGetWindow\")"))
        XCTAssertFalse(
            source.contains("@_silgen_name(\"_AXUIElementGetWindow\")"),
            "a name bound at link time keeps the helper from starting on a system without it")
        XCTAssertTrue(source.contains("guard let symbol = UnsafeRawPointer(bitPattern: address) else { return nil }"))
        XCTAssertTrue(
            source.contains("guard lookup(window, &number) == .success, number != 0 else { return nil }"),
            "a failed or empty answer is no link, so the pick is what it was")
    }

    private func body(of source: String, from start: String, to end: String) throws -> String {
        let begin = try XCTUnwrap(source.range(of: start), start)
        let stop = try XCTUnwrap(source.range(of: end, range: begin.upperBound..<source.endIndex), end)
        return String(source[begin.lowerBound..<stop.lowerBound])
    }

    private func helperSource() throws -> String {
        let packageRoot = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
        let mainPath = packageRoot
            .appendingPathComponent("Sources")
            .appendingPathComponent("ZeroCodeComputerUseMacOS")
            .appendingPathComponent("main.swift")
        return try String(contentsOf: mainPath, encoding: .utf8)
    }
}
