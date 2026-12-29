import XCTest
@testable import ZeroCodeComputerUseMacOSCore
@testable import ZeroCodeComputerUseMacOS

final class BackgroundInputTests: XCTestCase {
    func testCompetingFocusClaimsAreRefusedInsteadOfChoosingTheFirstField() {
        XCTAssertEqual(BackgroundInput.focus(among: []), .none)
        XCTAssertEqual(BackgroundInput.focus(among: [7, 7]), .one(7))
        XCTAssertEqual(BackgroundInput.focus(among: [7, 9]), .ambiguous)
        XCTAssertEqual(BackgroundInput.focus(among: [9, 7]), .ambiguous)
    }

    func testAdmissionMatchesTheSharedProviderTable() throws {
        for row in try SharedCaseTable.rows("background.tsv") {
            let refusal = BackgroundInput.validate(
                method: row[0], requested: true,
                restoresWindow: row[1] == "true", hasApp: row[2] == "true"
            )
            XCTAssertEqual(refusal?.rawValue ?? "ok", row[3], "\(row)")
        }
    }

    func testNativeDispatchRejectsGlobalInputBeforeTouchingTheDesktop() throws {
        let provider = Provider()
        for method in Provider.actingMethods.subtracting(BackgroundInput.methods) {
            XCTAssertThrowsError(try provider.handle(method: method, params: [
                "background": .bool(true), "app": .string("Fixture"),
            ])) { error in
                XCTAssertEqual((error as? ProviderError)?.code, "requires_foreground", method)
            }
        }
        XCTAssertThrowsError(try provider.handle(method: "getAppState", params: [
            "background": .bool(true), "restoreWindow": .bool(true), "app": .string("Fixture"),
        ])) { error in
            XCTAssertEqual((error as? ProviderError)?.code, "invalid_argument")
        }
        XCTAssertThrowsError(try provider.handle(method: "click", params: [
            "background": .string("true"), "app": .string("Fixture"),
        ])) { error in
            XCTAssertEqual((error as? ProviderError)?.code, "invalid_argument")
        }
    }

    func testActiveOrUnknownTargetCannotCompeteWithThePerson() {
        XCTAssertTrue(BackgroundInput.admitsTarget(42, foreground: 73))
        for foreground: Int32? in [nil, 0, -1, 42] {
            XCTAssertFalse(BackgroundInput.admitsTarget(42, foreground: foreground))
        }
        XCTAssertFalse(BackgroundInput.admitsTarget(0, foreground: 73))
    }

    func testATargetIsBehindInFrontOrUnknown() {
        XCTAssertEqual(BackgroundInput.admission(target: 42, foreground: 73), .behind)
        XCTAssertEqual(BackgroundInput.admission(target: 42, foreground: 42), .inFront)
        for foreground: Int32? in [nil, 0, -1] {
            XCTAssertNil(BackgroundInput.admission(target: 42, foreground: foreground), "an unknown front app is the person's")
        }
        XCTAssertNil(BackgroundInput.admission(target: 0, foreground: 73))
    }

    /// The workspace's front app only moves when the main run loop gets a
    /// turn, which a request thread does not wait for (t-197076: a background
    /// Return was refused seven times with ZeroCode in front). Told through
    /// the live answer first, a target the person left is behind and one they
    /// are in is in front; the workspace's word counts only when the live
    /// read cannot be had, and with neither the front app is unknown.
    func testTheLiveFrontAppDecidesAdmissionAndTheWorkspaceOnlyBacksItUp() {
        let target: Int32 = 42
        let other: Int32 = 73
        func admission(live: Int32?, workspace: Int32?) -> BackgroundInput.Admission? {
            BackgroundInput.admission(
                target: target,
                foreground: BackgroundInput.frontApp(live: { live }, workspace: { workspace })
            )
        }
        XCTAssertEqual(admission(live: other, workspace: target), .behind, "a stale workspace still names the target")
        XCTAssertEqual(admission(live: target, workspace: other), .inFront, "a stale workspace names the app the person left")
        XCTAssertEqual(admission(live: target, workspace: target), .inFront)
        XCTAssertEqual(admission(live: other, workspace: other), .behind)
        XCTAssertEqual(admission(live: target, workspace: nil), .inFront)
        XCTAssertEqual(admission(live: other, workspace: nil), .behind)
        XCTAssertEqual(admission(live: nil, workspace: target), .inFront, "the live read failed: the workspace answers, as it always did")
        XCTAssertEqual(admission(live: nil, workspace: other), .behind)
        XCTAssertNil(admission(live: nil, workspace: nil), "an unknown front app is the person's")
    }

    func testTheWorkspaceIsNotReadWhileTheLiveAnswerIsThere() {
        var liveReads = 0
        var workspaceReads = 0
        let live = BackgroundInput.frontApp(
            live: { liveReads += 1; return 73 },
            workspace: { workspaceReads += 1; return 42 }
        )
        XCTAssertEqual(live, 73)
        XCTAssertEqual([liveReads, workspaceReads], [1, 0])
        let backedUp = BackgroundInput.frontApp(
            live: { liveReads += 1; return nil },
            workspace: { workspaceReads += 1; return 42 }
        )
        XCTAssertEqual(backedUp, 42)
        XCTAssertEqual([liveReads, workspaceReads], [2, 1])
    }

    /// The helper's request threads read the app in front through the one live
    /// reader (`frontPidNow`: accessibility first, the workspace only as its
    /// fallback), never through the workspace itself: background admission,
    /// the press road's look at the person, and the report of whether the
    /// front moved.
    func testBackgroundAdmissionReadsTheFrontAppThroughTheOneLiveReader() throws {
        let source = try helperSource()
        let admission = try XCTUnwrap(Self.slice(source, from: "private func backgroundTargetIsInFront(", to: "private func standBackInTheirApp()"))
        XCTAssertTrue(admission.contains("BackgroundInput.admission(target: snapshot.app.pid, foreground: frontPidNow())"))
        XCTAssertFalse(admission.contains("NSWorkspace"), "the workspace answers only from inside the live reader")
        XCTAssertTrue(admission.contains("case nil: throw ProviderError.coded(\"requires_foreground\", BackgroundInput.unknownFrontWords)"), "an unknown front app is still refused")

        let reader = try XCTUnwrap(Self.slice(source, from: "private func frontPidNow() -> pid_t? {", to: "private func raiseSettled("))
        let live = try XCTUnwrap(reader.range(of: "live: { copyElement(AXUIElementCreateSystemWide(), kAXFocusedApplicationAttribute as String).flatMap(pidAttribute) }"))
        let workspace = try XCTUnwrap(reader.range(of: "workspace: { NSWorkspace.shared.frontmostApplication?.processIdentifier }"))
        XCTAssertTrue(reader.contains("BackgroundInput.frontApp("))
        XCTAssertLessThan(live.lowerBound, workspace.lowerBound, "accessibility first, the workspace as its fallback")

        let person = try XCTUnwrap(Self.slice(source, from: "static func pressPerson() -> PressCertainty.Person? {", to: "static func reading() -> DesktopBorrow.Reading {"))
        XCTAssertTrue(person.contains("guard let foreground = frontPidNow(), foreground > 0 else { return nil }"))
        XCTAssertFalse(person.contains("NSWorkspace"))

        let report = try XCTUnwrap(Self.slice(source, from: "private func actionResult(", to: "if params[\"deferObservation\"]?.bool == true,"))
        XCTAssertEqual(report.components(separatedBy: "frontPidNow()").count - 1, 2, "the front app before and after a background act is read the same way")
        XCTAssertFalse(report.contains("NSWorkspace"))
    }

    /// The helper asks both tables that count input when it looks for the
    /// person: the one of this Mac's devices, and the login session's, where the
    /// hand of someone who works through Screen Sharing is. What is held down is
    /// asked of the devices alone.
    func testThePersonIsLookedForInBothTablesThatCountInput() throws {
        let source = try helperSource()
        XCTAssertTrue(source.contains("static let inputTables: [CGEventSourceStateID] = [.hidSystemState, .combinedSessionState]"))
        let person = try XCTUnwrap(Self.slice(source, from: "static func pressPerson() -> PressCertainty.Person? {", to: "static func reading() -> DesktopBorrow.Reading {"))
        XCTAssertTrue(person.contains("inputTables.flatMap { table in"))
        XCTAssertTrue(person.contains("CGEventSource.counterForEventType(table, eventType: $0)"))
        let reading = try XCTUnwrap(Self.slice(source, from: "static func reading() -> DesktopBorrow.Reading {", to: "static func waitForThePerson() throws {"))
        for line in [
            "sinceKey: since([.keyDown, .flagsChanged], in: .hidSystemState),",
            "sincePointer: since(pointerEvents, in: .hidSystemState),",
            "sinceSessionKey: since([.keyDown, .flagsChanged], in: .combinedSessionState),",
            "sinceSessionPointer: since(pointerEvents, in: .combinedSessionState),",
            "buttonHeld: buttons.contains { CGEventSource.buttonState(.hidSystemState, button: $0) },",
            "modifierHeld: !CGEventSource.flagsState(.hidSystemState).intersection(chordFlags).isEmpty,",
        ] { XCTAssertTrue(reading.contains(line), line) }
        let chose = try XCTUnwrap(Self.slice(source, from: "private static func personChose(since launchedAt: TimeInterval) -> Bool {", to: "private static func giveBack(to front: NSRunningApplication) {"))
        XCTAssertTrue(chose.contains("DesktopBorrowHost.inputTables.contains { table in"))
        XCTAssertTrue(chose.contains("sinceClick: DesktopBorrowHost.since(pressEvents, in: table)"))
    }

    /// Keys sent in front whose window is behind go once more with it brought up,
    /// and the window that comes up is the one the act named, or a sheet of it that
    /// has the keyboard. What it shows after the act brings nothing up again.
    func testKeysInFrontBringTheirOwnWindowUpOnce() throws {
        let again = { (method: String, refusal: String, restored: Bool, guarded: Bool) in
            Provider.bringsItsWindowUp(method: method, params: restored ? ["restoreWindow": .bool(true)] : [:], refusal: refusal, guarded: guarded)
        }
        for method in ["typeText", "pressKey", "hotkey", "pasteText"] {
            XCTAssertTrue(again(method, "window_not_focused", false, false), method)
            XCTAssertFalse(again(method, "window_not_focused", true, false), "\(method): once")
            XCTAssertFalse(again(method, "window_not_focused", false, true), "\(method): held to the field it was read in")
            XCTAssertFalse(again(method, "person_typing", false, false), "\(method): the person comes first")
        }
        XCTAssertFalse(again("click", "window_not_focused", false, false))

        let source = try helperSource()
        XCTAssertTrue(source.contains("the window was brought up and is still not focused"), "nobody need have asked for it")
        let handle = try XCTUnwrap(Self.slice(source, from: "func handle(method: String, params: [String: JSONValue]) throws -> Any {", to: "static func bringsItsWindowUp("))
        XCTAssertTrue(handle.contains("where !background && !RequestContext.current.sent\n            && Self.bringsItsWindowUp("))
        XCTAssertTrue(handle.contains("return try act(method: method, params: foregroundParams(params), scoped: false)"))
        XCTAssertFalse(Provider.bringsItsWindowUp(method: "pressKey", params: ["windowIndex": .number(1)], refusal: "window_not_focused", guarded: false), "bringing a window up changes the places")
        let observe = try XCTUnwrap(Self.slice(source, from: "private func observe(params: [String: JSONValue], acting: Bool = false) throws -> Snapshot {", to: "let namespace = snapshotNamespace(params)"))
        XCTAssertTrue(observe.contains("let named = acting ? windowId : nil\n"), "a look brings up what it always did")
        XCTAssertTrue(observe.contains("try recoverWindow(app, windowId: named, windowBounds: named.flatMap { DesktopWindows.bounds(windowId: $0, ownerPid: owner.pid) }, orItsOwn: true)"))
        XCTAssertEqual(source.components(separatedBy: "orItsOwn: true").count, 2, "a click needs the window itself")
        let recovery = try XCTUnwrap(Self.slice(source, from: "private func recoverWindow(", to: "private func frontPidNow() -> pid_t? {"))
        XCTAssertTrue(recovery.contains("if orItsOwn, let focusedWindow, let named, belongs(focusedWindow, to: named) {\n            targetWindow = focusedWindow\n"), "its own sheet keeps the keyboard")
        let after = try XCTUnwrap(Self.slice(source, from: "private func lookAfterAct(", to: "private static func changes("))
        XCTAssertLessThan(try XCTUnwrap(after.range(of: "quiet[\"restoreWindow\"] = nil")).lowerBound, try XCTUnwrap(after.range(of: "observe(params: quiet)")).lowerBound)
    }

    /// The foreground road asks the same reader which app takes the keys
    /// (t-197091). Right after the helper raised the target — `recoverWindow`
    /// waits on `frontPidNow` — typed text is checked for its focus, a guarded
    /// key for its target app, and a desktop key for ZeroCode's own window,
    /// while the workspace still names the app that was in front before.
    func testForegroundInputReadsTheFrontAppThroughTheOneLiveReader() throws {
        let source = try helperSource()

        let focus = try XCTUnwrap(Self.slice(source, from: "private func isSameForegroundFocus(", to: "private func replaceForegroundSelection("))
        XCTAssertTrue(focus.contains("let currentFocus = frontPidNow() == snapshot.app.pid"))
        XCTAssertFalse(focus.contains("NSWorkspace"), "typed text is judged on the app that has the keys now")

        let guarded = try XCTUnwrap(Self.slice(source, from: "func currentVerifiedFocus() throws -> AXUIElement {", to: "guard let elementIndex = try optionalInteger(params, \"elementIndex\") else {"))
        XCTAssertTrue(guarded.contains("guard frontPidNow() == snapshot.app.pid else {"))
        XCTAssertTrue(guarded.contains("\"window_not_focused\", \"the target app is no longer frontmost; no key was sent\""), "the refusal is as it was")
        XCTAssertFalse(guarded.contains("NSWorkspace"), "a guarded key is not refused for the app that was in front before")

        let own = try XCTUnwrap(Self.slice(source, from: "static func refuseOwnFrontmost() throws {", to: "// MARK: - The last step is the person's"))
        XCTAssertTrue(own.contains("guard let front = frontPidNow(), isTrustedZeroCodeApplication(front) else { return }"))
        XCTAssertTrue(own.contains("\"app_blocked\", \"ZeroCode's own window is frontmost; keys would land in it"), "the refusal is as it was")
        XCTAssertFalse(own.contains("NSWorkspace"), "ZeroCode is refused when it has the keys now, and only then")
    }

    /// In the app the person has in front only the app's own press of a
    /// control that is no field goes: a field's press would move their
    /// keyboard focus, and a press with no action of the app's own would be a
    /// click in their key window.
    func testOnlyTheAppsOwnPressOfAControlThatIsNoFieldGoesInFront() {
        let own = { (actions: [String], textEntry: Bool, plain: Bool) in
            BackgroundInput.pressesInFront(
                action: BackgroundInput.clickAction(actions: actions, textEntry: textEntry, plainLeftClick: plain),
                textEntry: textEntry
            )
        }
        XCTAssertTrue(own(["AXPress"], false, true))
        XCTAssertTrue(own(["AXOpen"], false, true))
        // A field, even one that offers a press.
        XCTAssertFalse(own(["AXPress"], true, true))
        // No action of the app's own: it would be a window click.
        XCTAssertFalse(own([], false, true))
        XCTAssertFalse(own(["AXRaise", "AXShowMenu"], false, true))
        // A double click or a right click is no plain press.
        XCTAssertFalse(own(["AXPress"], false, false))
    }

    /// The helper's press road: in front it decides before anything is
    /// scrolled or pressed and stands back for the person there. It waits for
    /// nobody between its look and its press.
    func testAPressInFrontStandsBackForThePersonBeforeAnythingMoves() throws {
        let here = URL(fileURLWithPath: #filePath)
        let main = here.deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift")
        let source = try String(contentsOf: main, encoding: .utf8)
        let branch = try XCTUnwrap(source.range(of: "let inFront = person.foreground == snapshot.app.pid"))
        let body = source[branch.upperBound...].prefix(3500)
        let refuses = try XCTUnwrap(body.range(of: "guard BackgroundInput.pressesInFront(action: own, textEntry: textEntry) else { throw backgroundTargetInUse() }"))
        let stands = try XCTUnwrap(body.range(of: "try standBackInTheirApp()"))
        let scrolls = try XCTUnwrap(body.range(of: "try inView("))
        // The app's own press goes through the one background road, which
        // finds the control reachable before it presses (pinned below).
        let pressed = try XCTUnwrap(body.range(of: "return try backgroundAppAction(action, on: record, in: snapshot, person: person, at: requestedPoint)"))
        XCTAssertLessThan(refuses.lowerBound, stands.lowerBound)
        XCTAssertLessThan(stands.lowerBound, scrolls.lowerBound)
        XCTAssertLessThan(scrolls.lowerBound, pressed.lowerBound)

        let road = try XCTUnwrap(source.range(of: "private func standBackInTheirApp() throws {"))
        let stand = source[road.upperBound...].prefix(260)
        let asks = try XCTUnwrap(stand.range(of: "try DesktopBorrowHost.refuseIfThePersonIsBusy()"))
        let marks = try XCTUnwrap(stand.range(of: "context.asksThePerson = true"))
        XCTAssertLessThan(asks.lowerBound, marks.lowerBound, "the last look is asked for only once the first let it through")
        XCTAssertFalse(stand.contains("waitFor"), "nothing waits between the look an act was dispatched on and its press")
        XCTAssertEqual(source.components(separatedBy: "try standBackInTheirApp()").count - 1, 3, "the press, an app's own secondary action and the written value")

        // Keys, typed text, scrolling and a mirrored phone are refused in front as they were.
        XCTAssertGreaterThanOrEqual(source.components(separatedBy: "try admitBackgroundTarget(snapshot)").count - 1, 3)
    }

    /// A control under its list is scrolled out from under it before a
    /// background press (`requireReachable`). Behind the person that moves
    /// nothing of theirs; in the app they have in front it moves what they
    /// are reading, so there it is an act of its own: asked about, and counted
    /// as sent, so a refusal after it never says nothing was done.
    func testAListScrollInTheirAppIsAnActOfItsOwn() throws {
        let here = URL(fileURLWithPath: #filePath)
        let main = here.deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift")
        let source = try String(contentsOf: main, encoding: .utf8)
        let road = try XCTUnwrap(source.range(of: "private func requireReachable("))
        let body = source[road.upperBound...].prefix(1500)
        let front = try XCTUnwrap(body.range(of: "if RequestContext.current.inTheirApp {"))
        let asked = try XCTUnwrap(body.range(of: "guard try performActionChecked(record.element, \"AXScrollToVisible\") else { throw covered }"))
        let unasked = try XCTUnwrap(body.range(of: "_ = AXUIElementPerformAction(record.element, \"AXScrollToVisible\" as CFString)"))
        XCTAssertLessThan(front.lowerBound, asked.lowerBound)
        XCTAssertLessThan(asked.lowerBound, unasked.lowerBound, "behind the person the scroll is as it was")
        XCTAssertEqual(body.components(separatedBy: "AXUIElementPerformAction(").count - 1, 1)
    }

    /// An app's own action on its control goes behind the person — closing the
    /// menu it opened, confirming a field, stepping a value, an action the app
    /// named — but not one that raises a window over theirs or opens a menu
    /// over their app (t-125705).
    func testAnAppsOwnActionStaysInItsWindowButARaiseOrAMenuDoesNot() {
        for action in ["AXCancel", "AXConfirm", "AXIncrement", "AXDecrement", "AXPick", "AXShowAlternateUI", "AXPress",
                       "Name:Delete\nTarget:0x0\nSelector:(null)"] {
            XCTAssertTrue(BackgroundInput.secondaryActionStaysInItsWindow(action), action)
        }
        for action in ["AXRaise", "AXShowMenu"] {
            XCTAssertFalse(BackgroundInput.secondaryActionStaysInItsWindow(action), action)
        }
        XCTAssertTrue(BackgroundInput.methods.contains("performSecondaryAction"))
    }

    func testASecondaryActionIsNamedByItsRawOrItsShownName() {
        XCTAssertEqual(BackgroundInput.secondaryAction("cancel", among: ["AXPress", "AXCancel"]), "AXCancel")
        XCTAssertEqual(BackgroundInput.secondaryAction("AXCancel", among: ["AXCancel"]), "AXCancel")
        XCTAssertEqual(BackgroundInput.secondaryAction("Scroll Down", among: ["AXScrollUpByPage", "AXScrollDownByPage"]), "AXScrollDownByPage")
        XCTAssertNil(BackgroundInput.secondaryAction("raise", among: ["AXPress", "AXCancel"]), "only what the control offers")
        XCTAssertNil(BackgroundInput.secondaryAction("cancel", among: []))
    }

    /// The helper's secondary-action road behind the person: what takes their
    /// screen is refused first, in their front app it stands back as a press
    /// does, and only then is anything scrolled or pressed — through the one
    /// road a click's own press takes.
    func testABackgroundSecondaryActionRefusesTheDeskThenStandsBackThenActs() throws {
        let source = try helperSource()
        let road = try XCTUnwrap(source.range(of: "private func backgroundSecondaryAction(_ action: String, on found: ElementRecord, in snapshot: Snapshot) throws -> [String: Any] {"))
        let body = source[road.upperBound...].prefix(1900)
        let desk = try XCTUnwrap(body.range(of: "guard BackgroundInput.secondaryActionStaysInItsWindow(action) else {"))
        let front = try XCTUnwrap(body.range(of: "if person.foreground == snapshot.app.pid {"))
        let refuses = try XCTUnwrap(body.range(of: "guard BackgroundInput.pressesInFront(action: action, textEntry: MarkPin.textEntryRoles.contains(found.role)) else { throw backgroundTargetInUse() }"))
        let stands = try XCTUnwrap(body.range(of: "try standBackInTheirApp()"))
        let acts = try XCTUnwrap(body.range(of: "return try backgroundAppAction(action, on: record, in: snapshot, person: person)"))
        XCTAssertLessThan(desk.lowerBound, front.lowerBound)
        XCTAssertLessThan(front.lowerBound, refuses.lowerBound)
        XCTAssertLessThan(refuses.lowerBound, stands.lowerBound)
        XCTAssertLessThan(stands.lowerBound, acts.lowerBound)
        XCTAssertFalse(body.contains("AXUIElementPerformAction("), "it acts only through the checked road")

        let action = try XCTUnwrap(source.range(of: "private func backgroundAppAction("))
        let act = source[action.upperBound...].prefix(1850)
        let reaches = try XCTUnwrap(act.range(of: "try requireReachable(record, in: snapshot, at: requestedPoint, beforeScroll: requireCertainPress)"))
        let performs = try XCTUnwrap(act.range(of: "guard try performActionChecked(record.element, action, beforeSend: requireCertainPress) else {"))
        XCTAssertLessThan(reaches.lowerBound, performs.lowerBound)
        XCTAssertTrue(act.contains("no fallback was attempted"))

        let dispatch = try XCTUnwrap(source.range(of: "private func performSecondaryAction(params: [String: JSONValue], snapshot: Snapshot) throws -> [String: Any] {"))
        let entry = source[dispatch.upperBound...].prefix(1850)
        let named = try XCTUnwrap(entry.range(of: "guard let action = offered else {"))
        let behind = try XCTUnwrap(entry.range(of: "return try backgroundSecondaryAction(action, on: found, in: snapshot)"))
        XCTAssertLessThan(named.lowerBound, behind.lowerBound)
    }

    /// The person's last step (§1.5) holds a secondary action behind them as
    /// it holds a press: a confirm is read with the default button it fires,
    /// and a control nothing can be read of is not acted on unasked.
    func testABackgroundSecondaryActionIsHeldForThePersonsLastStepAndRefusedUnread() throws {
        let source = try helperSource()
        let guardRoad = try XCTUnwrap(source.range(of: "case \"performSecondaryAction\":\n            let snapshot = try loadSnapshot()"))
        let body = source[guardRoad.upperBound...].prefix(1800)
        XCTAssertTrue(body.contains("try secondaryPressFace(action, item: found.element, requireAnswer: background)"))
        XCTAssertTrue(source.contains("switch nearestDefaultButton(item, strict: requireAnswer)"))
        XCTAssertTrue(body.contains("defaultButton: face.defaultButton, in: snapshot"))
        let unread = try XCTUnwrap(body.range(of: "guard let text = face.label else {"))
        let refused = try XCTUnwrap(body.range(of: "throw ProviderError.coded(\"element_not_found\", ReadingRefusal.backgroundTarget(.notAControl))"))
        XCTAssertLessThan(unread.lowerBound, refused.lowerBound)
        // The guard reads every acting request before it is dispatched, this one too.
        let dispatch = try XCTUnwrap(source.range(of: "let kind = confirmKind(of: target, words: words) {"))
        let held = source[dispatch.upperBound...].prefix(1400)
        XCTAssertTrue(held.contains("throw ProviderError.confirmation(message, token: approval.token)"))
    }

    private func helperSource() throws -> String {
        let here = URL(fileURLWithPath: #filePath)
        let main = here.deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift")
        return try String(contentsOf: main, encoding: .utf8)
    }

    /// The text between two markers of the helper's source.
    private static func slice(_ source: String, from start: String, to end: String) -> String? {
        guard let from = source.range(of: start), let to = source.range(of: end, range: from.upperBound..<source.endIndex) else { return nil }
        return String(source[from.lowerBound..<to.lowerBound])
    }

    func testOneAdvertisedSemanticClickOrNoClick() {
        XCTAssertEqual(BackgroundInput.clickAction(actions: ["AXPress", "AXConfirm"], textEntry: false, plainLeftClick: true), "AXPress")
        XCTAssertNil(BackgroundInput.clickAction(actions: ["AXRaise", "AXFocused"], textEntry: false, plainLeftClick: true))
        XCTAssertEqual(BackgroundInput.clickAction(actions: ["AXPress"], textEntry: true, plainLeftClick: true), "AXPress")
        XCTAssertNil(BackgroundInput.clickAction(actions: ["AXConfirm", "AXOpen", "AXFocused"], textEntry: true, plainLeftClick: true))
        XCTAssertNil(BackgroundInput.clickAction(actions: ["AXPress"], textEntry: false, plainLeftClick: false))
        XCTAssertNil(BackgroundInput.clickAction(actions: [], textEntry: false, plainLeftClick: true))
    }

    func testScrollingChoosesOnlyAnUnambiguousNestedContainer() {
        let outer = BackgroundInput.Scroller(index: 1, frame: CGRect(x: 0, y: 0, width: 300, height: 300))
        let inner = BackgroundInput.Scroller(index: 2, frame: CGRect(x: 10, y: 10, width: 90, height: 90))
        let crossing = BackgroundInput.Scroller(index: 3, frame: CGRect(x: 15, y: 0, width: 90, height: 90))
        let same = BackgroundInput.Scroller(index: 4, frame: inner.frame)
        let point = CGPoint(x: 20, y: 20)
        XCTAssertEqual(BackgroundInput.scrollTarget(at: point, among: [outer, inner]), 2)
        XCTAssertNil(BackgroundInput.scrollTarget(at: point, among: [inner, crossing]))
        XCTAssertNil(BackgroundInput.scrollTarget(at: point, among: [inner, same]))
        XCTAssertNil(BackgroundInput.scrollTarget(at: CGPoint(x: 500, y: 500), among: [outer]))
        XCTAssertNil(BackgroundInput.scrollTarget(at: CGPoint(x: CGFloat.nan, y: 20), among: [outer]))
    }
}
