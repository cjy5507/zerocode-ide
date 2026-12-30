import CoreGraphics
import XCTest
@testable import ZeroCodeComputerUseMacOSCore

/// A press refused because its look showed no control says which of the
/// look's gaps it may have fallen into: the control shows the words only in
/// its text, the look stopped early, or the control stands in another of the
/// app's windows (t-121372). Nothing is pressed either way.
final class ReadingRefusalTests: XCTestCase {
    private let authorize = ReadingRefusal.OtherWindow(windowId: 237041, title: "Authorize Acme")

    func testAWholeLookWithOneWindowKeepsTheRefusalItAlwaysGave() {
        XCTAssertEqual(
            ReadingRefusal.noControl(app: "Fixture", windowTitle: "Report", words: "--role AXButton --label «Continue»", shown: nil, cut: nil, others: nil),
            "no control in Fixture's window «Report» reads --role AXButton --label «Continue»; look with --marks, or find"
        )
        XCTAssertNil(ReadingRefusal.shownWords([]))
        XCTAssertNil(ReadingRefusal.cutWords(truncated: false, cutShort: nil, maxDepthReached: false, read: 34, maxNodes: 1200))
        XCTAssertNil(ReadingRefusal.otherWindowsWords(app: "Fixture", others: []))
    }

    private func shown(_ index: Int, _ role: String, name: String, title: String? = nil, value: String? = nil, description: String? = nil) -> ReadingRefusal.Shown {
        ReadingRefusal.Shown(face: ElementFace(index: index, role: role, label: title, value: value, description: description), name: name)
    }

    func testAnElementThatShowsTheWordsOnlyInItsTextIsNamedByNumber() {
        let query = ElementQuery(text: nil, role: nil, label: "Authorize")
        let found = ReadingRefusal.shownOnly(query, among: [shown(12, "AXLink", name: "[Authorize](https://example.com/a)")])
        XCTAssertEqual(found, [ElementFace(index: 12, role: "AXLink", label: "Authorize", value: nil, description: nil)])
        XCTAssertEqual(
            ReadingRefusal.shownWords(found),
            "these words show only in the text of 12 AXLink «Authorize», which a click by words does not read: press one by its --element-index"
        )
        let rows = (1...4).map { ElementFace(index: $0, role: "AXRow", label: "Authorize \($0)", value: nil, description: nil) }
        XCTAssertEqual(
            ReadingRefusal.shownWords(rows),
            "these words show only in the text of 1 AXRow «Authorize 1»; 2 AXRow «Authorize 2»; 3 AXRow «Authorize 3» and 1 more, which a click by words does not read: press one by its --element-index"
        )
    }

    /// t-121539 고칠 것 2: a link's address is not its text, and an element
    /// whose label already holds a word is not one that shows it only in its text.
    func testALinkAddressAndAMatchedLabelAreNotTextOnly() {
        let settings = ElementQuery(text: nil, role: nil, label: "Settings")
        XCTAssertEqual(ReadingRefusal.shownOnly(settings, among: [shown(3, "AXLink", name: "[Profile](https://example.com/settings/profile)")]), [])
        let both = ElementQuery(text: "now", role: nil, label: "Continue")
        XCTAssertEqual(ReadingRefusal.shownOnly(both, among: [shown(4, "AXButton", name: "Continue now", title: "Continue")]), [])
        let asButton = ElementQuery(text: nil, role: "button", label: "Authorize")
        XCTAssertEqual(ReadingRefusal.shownOnly(asButton, among: [shown(5, "AXLink", name: "[Authorize](https://example.com/a)")]), [])
        XCTAssertEqual(ReadingRefusal.shownText(role: "AXLink", name: "[Save \\[draft\\]](https://example.com/s)"), "Save [draft]")
        XCTAssertEqual(ReadingRefusal.shownText(role: "AXButton", name: "[Save](x)"), "[Save](x)")
        XCTAssertEqual(ReadingRefusal.shownText(role: "AXLink", name: "Save"), "Save")
    }

    /// t-121539 I-5: one item of a refusal keeps 80 characters at most.
    /// t-121849: no element whose shown text holds one of the person's
    /// confirmation words is offered, since the check reads another of its
    /// names; any other is offered as before.
    func testAnElementWhoseTextHoldsAConfirmationWordIsNotOffered() {
        let guardWords = ["payment": ["pay"], "transfer": ["transfer"], "delete": ["delete"]]
        let project = ElementQuery(text: nil, role: nil, label: "project")
        let goLink = shown(7, "AXLink", name: "[Delete project](https://example.com/projects/1/delete)", description: "Go")
        XCTAssertEqual(ReadingRefusal.shownOnly(project, among: [goLink], guardWords: guardWords), [])
        XCTAssertEqual(ReadingRefusal.shownOnly(project, among: [goLink]).map(\.index), [7], "without the person's words it is offered")
        let authorize = ElementQuery(text: nil, role: nil, label: "Authorize")
        let plain = shown(12, "AXLink", name: "[Authorize](https://example.com/a)")
        XCTAssertEqual(ReadingRefusal.shownOnly(authorize, among: [plain], guardWords: guardWords).map(\.index), [12])
    }

    /// t-122111 Q2: a control under another window of the same app is
    /// refused with that window named and looked at first — never moved out of
    /// the way, nor brought to the front; under anything else the refusal
    /// keeps the words it always had.
    func testAControlUnderAnotherWindowOfItsAppNamesThatWindowAndLeavesItWhereItStands() {
        let front = ReadingRefusal.OtherWindow(windowId: 243600, title: "Home | Fixture")
        let said = ReadingRefusal.covered(index: 9, by: "AXButton Overview", otherWindow: front)
        XCTAssertTrue(said.hasPrefix("element 9 is covered at its centre by AXButton Overview, which stands in another window of this app (--window-id 243600 «Home | Fixture»)"), said)
        XCTAssertTrue(said.contains("Look at that window by its --window-id and settle what it asks first"), said)
        XCTAssertTrue(said.hasSuffix("ask the person"), said)
        XCTAssertFalse(said.lowercased().contains("move that") || said.contains("aside"), "what it asks is not stepped around: \(said)")
        XCTAssertFalse(said.lowercased().contains("focus"), "nor is a window brought to the front: \(said)")
        XCTAssertFalse(said.contains("--marks"), "looking again does not clear another window: \(said)")
        XCTAssertEqual(
            ReadingRefusal.covered(index: 2, by: "AXButton Overview", otherWindow: nil),
            "element 2 is covered at its centre by AXButton Overview; look again with --marks"
        )
        XCTAssertEqual(ReadingRefusal.covered(index: 3, by: "", otherWindow: nil), "element 3 is covered at its centre; look again with --marks")
    }

    /// t-122948: a window that publishes no number of its own — Chrome's, the
    /// twin fixture's — is still named, by the number the library links it to.
    func testAWindowThatPublishesNoNumberIsStillNamedByItsLink() {
        XCTAssertEqual(ReadingRefusal.windowID(published: nil, linked: { 243600 }), 243600)
        var asked = false
        XCTAssertEqual(ReadingRefusal.windowID(published: 7, linked: { asked = true; return 9 }), 7)
        XCTAssertFalse(asked, "a published number is read first and the link is not asked")
        XCTAssertNil(ReadingRefusal.windowID(published: nil, linked: { nil }))
    }

    func testALongTitleOrTextIsClippedToEightyCharacters() {
        let long = String(repeating: "a", count: 300)
        let window = ReadingRefusal.otherWindowsWords(app: "Notes", others: [.init(windowId: 7, title: long)]) ?? ""
        XCTAssertTrue(window.contains("«" + String(repeating: "a", count: 79) + "…»"), window)
        XCTAssertFalse(window.contains(String(repeating: "a", count: 80)), window)
        let text = ReadingRefusal.shownWords([ElementFace(index: 1, role: "AXRow", label: long, value: nil, description: nil)]) ?? ""
        XCTAssertTrue(text.contains("«" + String(repeating: "a", count: 79) + "…»"), text)
    }

    func testALookThatStoppedEarlySaysWhereAndWhy() {
        XCTAssertEqual(
            ReadingRefusal.cutWords(truncated: true, cutShort: "time_budget", maxDepthReached: false, read: 812, maxNodes: 1200),
            "this look stopped at its time budget after 812 elements, before the end of the window"
        )
        XCTAssertEqual(
            ReadingRefusal.cutWords(truncated: true, cutShort: nil, maxDepthReached: false, read: 1200, maxNodes: 1200),
            "this look stopped at its 1200-element limit, before the end of the window"
        )
        XCTAssertEqual(
            ReadingRefusal.cutWords(truncated: true, cutShort: nil, maxDepthReached: true, read: 300, maxNodes: 1200),
            "this look read no deeper than its depth limit, so deeper elements were not read"
        )
        XCTAssertEqual(
            ReadingRefusal.cutWords(truncated: true, cutShort: "app_unresponsive", maxDepthReached: false, read: 40, maxNodes: 1200),
            "the app stopped answering after 40 elements, before the end of the window"
        )
        XCTAssertEqual(
            ReadingRefusal.cutWords(truncated: false, cutShort: WebTreeSettling.buildingCode, maxDepthReached: false, read: 4, maxNodes: 1200),
            "this look caught the app still building its web tree"
        )
    }

    func testTheAppsOtherWindowsAreNamedByNumberAndTitle() {
        XCTAssertEqual(
            ReadingRefusal.otherWindowsWords(app: "Google Chrome", others: [authorize, .init(windowId: 9, title: nil)]),
            "Google Chrome has other windows on screen: --window-id 237041 «Authorize Acme», --window-id 9; the control may be in one of them — look at it by its --window-id"
        )
        let five = (1...5).map { ReadingRefusal.OtherWindow(windowId: CGWindowID($0), title: " ") }
        XCTAssertEqual(
            ReadingRefusal.otherWindowsWords(app: "Notes", others: five),
            "Notes has other windows on screen: --window-id 1, --window-id 2, --window-id 3 and 2 more; the control may be in one of them — look at it by its --window-id"
        )
    }

    func testTheRefusalCarriesTheCutAndTheOtherWindowsAfterItsOwnWords() {
        let said = ReadingRefusal.noControl(
            app: "Google Chrome",
            windowTitle: "Home | Acme",
            words: "--label «Authorize»",
            shown: nil,
            cut: "this look stopped at its time budget after 812 elements, before the end of the window",
            others: ReadingRefusal.otherWindowsWords(app: "Google Chrome", others: [authorize])
        )
        XCTAssertTrue(said.hasPrefix("no control in Google Chrome's window «Home | Acme» reads --label «Authorize»; look with --marks, or find; "), said)
        XCTAssertTrue(said.contains("time budget after 812 elements"), said)
        XCTAssertTrue(said.hasSuffix("--window-id 237041 «Authorize Acme»; the control may be in one of them — look at it by its --window-id"), said)
    }

    func testABackgroundPointInAnotherWindowIsNamedAndStillRefused() {
        let said = ReadingRefusal.backgroundTarget(.anotherWindow(authorize))
        XCTAssertTrue(said.hasPrefix("the background confirmation target is not a readable control: "), said)
        XCTAssertTrue(said.contains("another of the app's windows (--window-id 237041 «Authorize Acme»)"), said)
        XCTAssertTrue(said.hasSuffix("no input was sent"), said)
    }

    func testABackgroundPointPastTheCutSaysTheLookStopped() {
        let said = ReadingRefusal.backgroundTarget(.notReached("this look stopped at its 1200-element limit, before the end of the window"))
        XCTAssertTrue(said.hasPrefix("the background confirmation target is not a readable control: this look stopped"), said)
        XCTAssertTrue(said.hasSuffix("observe again before retrying; no input was sent"), said)
    }

    func testAContainerOrAnUnlabelledControlIsRefusedInTheWordsItAlwaysWas() {
        XCTAssertEqual(
            ReadingRefusal.backgroundTarget(.notAControl),
            "the background confirmation target is not a readable control; observe again before retrying; no input was sent"
        )
    }
}

/// The helper's refusals are built by those words, so a look's gap reaches the caller.
final class ReadingRefusalSourceTests: XCTestCase {
    private func helperSource() throws -> String {
        let here = URL(fileURLWithPath: #filePath)
        let main = here.deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift")
        return try String(contentsOf: main, encoding: .utf8)
    }

    private func body(of function: String, in source: String) throws -> Substring {
        let start = try XCTUnwrap(source.range(of: function), function)
        let end = try XCTUnwrap(source.range(of: "\n    }\n", range: start.upperBound..<source.endIndex), function)
        return source[start.upperBound..<end.lowerBound]
    }

    func testAClickByReadingThatFindsNoneSaysWhatTheLookMissed() throws {
        let chosen = try body(of: "private func chosenIndex(_ query: ElementQuery, in snapshot: Snapshot, guardWords: [String: [String]]? = nil) throws -> Int {", in: try helperSource())
        XCTAssertTrue(chosen.contains("ReadingRefusal.noControl("), String(chosen))
        XCTAssertTrue(chosen.contains("shown: ReadingRefusal.shownWords(shownFaces(query, in: snapshot, guardWords: guardWords))"), String(chosen))
        XCTAssertTrue(chosen.contains("cut: lookCut(snapshot)"), String(chosen))
        XCTAssertTrue(chosen.contains("others: otherWindowsWords(snapshot)"), String(chosen))
    }

    func testTheBackgroundConfirmationSaysWhereToLookAndStillRefuses() throws {
        let source = try helperSource()
        let confirm = try XCTUnwrap(source.range(of: "func label(_ record: ElementRecord?"))
        let label = source[confirm.upperBound...].prefix(1_400)
        XCTAssertTrue(label.contains("let why = record == nil ? unreadablePoint(point, in: snapshot) : .notAControl"), String(label))
        XCTAssertTrue(label.contains("throw ProviderError.coded(\"element_not_found\", ReadingRefusal.backgroundTarget(why))"), String(label))
        XCTAssertTrue(source.contains("return try label(backgroundClickRecord(at: point, in: snapshot), in: snapshot, at: point)"))
    }

    /// A click by number, one behind the person and a press by its action's
    /// name are asked about by all the words of the control they press, as a
    /// click at a point is; the approval stays bound to the label it was.
    func testAPressIsAskedAboutByAllItsControlSays() throws {
        let asked = try confirming()
        XCTAssertTrue(asked.lowercased().contains("words(record.element, shown: text)"), String(asked))
        XCTAssertTrue(asked.contains("ords($0.element, shown: faceLabel($0.element))"), String(asked))
        XCTAssertTrue(asked.contains("RequestContext.current.pressedWords = pressWords(found.element, shown: face.label)\n            return RequestContext.current.pressedWords"), String(asked))
    }

    /// So is a Return or a Space on it, a dialog's default button too; a field
    /// takes no press, and answers by its own name.
    func testAKeyIsAskedAboutByAllTheControlItPressesSays() throws {
        let source = try helperSource()
        let keys = try XCTUnwrap(source.range(of: "private func keyPressLabels(_ chord: String, focused: AXUIElement?, window: AXUIElement?) -> String? {"))
        XCTAssertTrue(source[keys.upperBound...].prefix(500).contains("label: keyWords)"))
        let words = try XCTUnwrap(source.range(of: "private func keyWords(_ element: AXUIElement) -> String? {"))
        XCTAssertTrue(source[words.upperBound...].prefix(300).contains("return pressFace(element).presses ? pressWords(element, shown: shown) : shown"))
        XCTAssertTrue(source.contains("let fired = button.flatMap(keyWords)"))
    }

    /// And a Return in a page's field, or a confirm that stands for one, by the
    /// buttons of the form it may send too.
    func testAReturnInAPageIsAskedAboutByTheButtonsOfItsFormToo() throws {
        let source = try helperSource()
        XCTAssertTrue(source.contains("guard firesDefaultButton(chord), let focused else { return read }\n    return ConfirmationTarget.labels(focused: read, defaultButton: formSends(focused))"))
        XCTAssertTrue(source.contains("ConfirmationTarget.labels(focused: fired, defaultButton: action == \"AXConfirm\" ? formSends(item) : nil)"))
    }

    /// One plain click in a text field only puts the cursor there, whatever
    /// the field is called: a "Transfer amount" is not asked about.
    func testAClickThatOnlyPutsTheCursorInAFieldIsNotAskedAbout() throws {
        let asked = try confirming()
        XCTAssertTrue(asked.contains("let plain = params[\"mouseButton\"]?.string ?? \"left\" == \"left\" && params[\"clickCount\"]?.number ?? 1 <= 1 && (params[\"modifiers\"]?.string ?? \"\").isEmpty"), String(asked))
        XCTAssertTrue(asked.contains("try checkedPress(record.element, label: text, in: snapshot)\n                return typesInto(record.element) ? nil : words(record.element, shown: text)"), String(asked))
        XCTAssertTrue(asked.contains("let named = record.flatMap { typesInto($0.element) ? nil : words($0.element, shown: faceLabel($0.element)) }"), String(asked))
    }

    /// A press at a point where accessibility names no control - a mirrored
    /// phone, a remote desktop - is asked about by what a picture shows there,
    /// a press on words read off one too; a drag by where it lets go.
    func testAPressOnAPictureIsAskedAboutByWhatItShowsThere() throws {
        let asked = try confirming()
        for road in ["return pointed(point, in: snapshot)", "return pointed(try desktopPoint(params, \"x\", \"y\"))", "return pointed(try desktopPoint(params, \"toX\", \"toY\"), from: try desktopPoint(params, \"fromX\", \"fromY\"))"] {
            XCTAssertTrue(asked.contains(road), road)
        }
        XCTAssertTrue(asked.contains("guard pictures, hit.map(controlSpeaks) != true, let shown = pictureWords(at: point, from: start, window: window) else { return said }"), String(asked))
        let source = try helperSource(), picture = try XCTUnwrap(source.range(of: "private func pictureWords("))
        for step in ["guard screenCaptureTrusted(),", "linesPressed(at: point, from: start, in: lines,"] {
            XCTAssertTrue(source[picture.upperBound...].prefix(1_000).contains(step), step)
        }
    }

    /// A key goes where the focus is now, not where the look found it; and
    /// Command with a Delete key, but in a field, throws away what is chosen.
    func testAKeyIsReadOffTheLiveFocus() throws {
        let asked = try confirming()
        XCTAssertTrue(asked.contains(": appFocusedElement(snapshot.app.pid) ?? focusedRecord(snapshot)?.element"), String(asked))
        XCTAssertTrue(asked.contains("throwsAway(chord)"), String(asked))
        // It says the same words in every app: the question names the one it goes to.
        XCTAssertTrue(asked.contains("\"\\(chord) (delete) in \\(app?.name ?? focusedAppName(focused))\""), String(asked))
    }

    /// Text typed behind the person may leave its field by a Tab, and its next
    /// space press what the keyboard is on then: it is held as in front.
    func testTextTypedBehindThePersonIsHeldAsInFront() throws {
        let source = try helperSource()
        let typed = try body(of: "private func typeText(params: [String: JSONValue]) throws -> [String: Any] {", in: source)
        XCTAssertEqual(typed.components(separatedBy: "guardWords: confirmGuardWords(params[\"confirmGuard\"])").count, 3, String(typed))
        XCTAssertTrue(source.contains("config: config, background: snapshot, guardWords: guardWords)"))
    }

    private func confirming() throws -> Substring {
        let source = try helperSource()
        return source[try XCTUnwrap(source.range(of: "func confirmTarget(method: String,")).upperBound...]
    }

    /// What is written on a control is read once more in the last moment before
    /// a press behind the person: its name may leave out the "Pay" on it.
    func testThePressBehindReadsTheWordsOnTheControlInItsLastMomentToo() throws {
        let source = try helperSource(), asked = try confirming()
        XCTAssertTrue(asked.contains("let own = pressWords(element, shown: shown)\n            RequestContext.current.pressedWords = own"), String(asked))
        let last = try XCTUnwrap(source.range(of: "private func requireBackgroundPress("))
        XCTAssertTrue(source[last.upperBound...].prefix(2_600).contains("try PressCertainty.requireWords(pressWords(item, shown: face.label), read: read, guards: RequestContext.current.guards)"))
        XCTAssertTrue(source.contains("context.guards = params[\"pressApproval\"] == nil ? confirmGuardWords(params[\"confirmGuard\"]) ?? [:] : nil"))
    }

    /// In front too: the window comes up and the pointer goes to its place
    /// between the reading that asks about it and the press.
    func testThePressInFrontReadsWhatItLandsOnInItsLastMomentToo() throws {
        let source = try helperSource()
        let click = try body(of: "private func click(params: [String: JSONValue], snapshot: Snapshot) throws -> [String: Any] {", in: source)
        // The reading takes time: a stop or the person's own hands may come in it.
        // Once the pointer was moved there only a stop is heard, as before.
        let last = try XCTUnwrap(click.range(of: "if confirmKind(of: now, words: words) != nil { throw pressRefusal(.targetChanged) }"), String(click))
        let after = click[last.upperBound...].components(separatedBy: .newlines).map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty && !$0.hasPrefix("//") }
        XCTAssertEqual(Array(after.prefix(2)), ["try OperatorHandHost.sleep(nanoseconds: 0)", "try RequestContext.current.askThePersonIfFirst()"])
        XCTAssertTrue(click.contains("performClickAction(record: record, mouseButton: button, beforePress: { try requireNoLastStep() })"), String(click))
        // The pointer presses what stands at its place, whatever was named.
        let pointer = click.components(separatedBy: "try Input.click(").dropFirst()
        XCTAssertEqual(pointer.count, 2)
        for (one, asked) in zip(pointer, ["requireNoLastStep(at: point)", "requireNoLastStep()"]) { XCTAssertTrue(one.prefix(280).contains("beforePress: { try \(asked) }"), one) }
        XCTAssertTrue(source.contains("guard let place, let there = pointed(place, in: snapshot) else { return named }"))
        let control = try XCTUnwrap(source.range(of: "let control = elementAtPoint(point, in: targetWindow.app.pid).map(controlSpeaks) == true\n"))
        XCTAssertTrue(source[control.upperBound...].drop { $0 == " " }.hasPrefix("try beforePress()\n"), "asked last")
        // A picture is read once: that takes far longer than the press.
        XCTAssertTrue(click.contains("shortcut: { _ in nil }, pictures: false, place: place)"), String(click))
    }

    /// The question shows all a control says, so a yes behind the person is
    /// good for all of it: a price that changed under it is asked about anew.
    func testAYesIsGoodForTheWordsItWasAskedBy() throws {
        let source = try helperSource()
        let validate = try body(of: "private func validatePressApproval(", in: source)
        XCTAssertTrue(validate.contains("guard asked == approval.asked, approval.target.matches("), String(validate))
        XCTAssertTrue(source.contains("target: checked, asked: target,"))
        // In front there is no element to hold it to, and the words are.
        XCTAssertTrue(source.contains("guard now?.trimmingCharacters(in: .whitespacesAndNewlines) == asked.trimmingCharacters(in: .whitespacesAndNewlines) else {"))
        XCTAssertTrue(source.contains("try target.requireApproval(params[\"confirmedTarget\"]?.string, label: try? confirmTarget("))
    }

    /// The person answers in ZeroCode's own window, and a key sent with the yes
    /// was refused for landing in it: the app the question was raised in comes
    /// back first, then the words are read again, then the key goes.
    func testAYesInFrontGoesOnInTheAppItWasAskedIn() throws {
        let dispatch = try body(of: "private func dispatch(method: String, params unmarked: [String: JSONValue]) throws -> Any {", in: try helperSource())
        let steps = [
            // One asked behind the person was not asked in the app in front.
            "if params[\"background\"]?.bool != true {\n                let front = frontPidNow()",
            "askedInFront = front", "ProviderError.coded(\"confirmation_required\", message)",
            "if !context.borrowed, params[\"background\"]?.bool != true, params[\"confirmed\"]?.bool == true,",
            // The app it names comes first, and an action of a control needs none in front.
            "method != \"performSecondaryAction\"", "params[\"app\"]?.string ?? asked.map { \"pid:\\($0)\" }",
            "{ try recoverWindow(app) }",
            // The hand that has just said yes is waited out in the app brought back.
            "context.personWait?.front = frontPidNow()",
            "try DesktopSelf.refuseOwnFrontmost()", "let now = try confirmTarget(",
        ].map { dispatch.range(of: $0)?.lowerBound }
        let found = steps.compactMap { $0 }
        XCTAssertEqual(found.count, steps.count, "\(steps.map { $0 != nil })")
        XCTAssertEqual(found, found.sorted())
    }

    /// t-122111 Q2: the window's name is read for the refusal's words alone, once
    /// it is decided that the control is not on top at its centre. What an act of
    /// the control's own may do behind an ordinary window is `CoveredPressTests`'.
    func testACoveredControlIsDecidedAsBeforeAndOnlyItsWordsNameTheWindow() throws {
        let source = try helperSource()
        let onTop = try body(of: "private func requireOnTop(_ record: ElementRecord, in snapshot: Snapshot, background: Bool = false, at requestedPoint: CGPoint? = nil, reach: MarkPin.Reach = .press, ownAct: Bool = false) throws {", in: source)
        XCTAssertTrue(onTop.contains("if MarkPin.onTop(hit: hit, target: record.element, reach: reach, parent: { copyElement($0, kAXParentAttribute as String) }, same: { CFEqual($0, $1) }) {\n            return\n        }"), String(onTop))
        let decided = try XCTUnwrap(onTop.range(of: "if MarkPin.onTop(hit: hit"))
        let worded = try XCTUnwrap(onTop.range(of: "ReadingRefusal.covered(index: record.index, by: covering, otherWindow: coveringWindow(hit, in: snapshot))"))
        XCTAssertLessThan(decided.lowerBound, worded.lowerBound)
        // A page's first answer that calls it covered is asked for again before it is believed.
        let again = try XCTUnwrap(onTop.range(of: "} else if showsAPage(snapshot), requestedPoint != nil || scrollAreaHiding(record, in: snapshot) == nil {\n            let later = try MarkPin.askedAgain(\n                hit, takes: { MarkPin.onTop(hit: $0,"))
        let taken = try XCTUnwrap(onTop.range(of: "if later.takes { return }\n            hit = later.hit\n"))
        XCTAssertLessThan(decided.lowerBound, again.lowerBound)
        XCTAssertLessThan(again.lowerBound, taken.lowerBound)
        XCTAssertLessThan(taken.lowerBound, worded.lowerBound)
        let owner = try body(of: "private func coveringWindow(_ hit: AXUIElement, in snapshot: Snapshot) -> ReadingRefusal.OtherWindow? {", in: source)
        XCTAssertTrue(owner.contains("owner == snapshot.app.pid"), String(owner))
        XCTAssertTrue(owner.contains("number != snapshot.windowId"), String(owner))
        // Both refusals that name another window read its linked number when it publishes none (t-122948).
        let linked = "ReadingRefusal.windowID(published: windowNumber(window), linked: { WindowServerNumber.of(window) })"
        XCTAssertTrue(owner.contains(linked), String(owner))
        let point = try body(of: "private func unreadablePoint(_ point: CGPoint?, in snapshot: Snapshot) -> ReadingRefusal.Unreadable {", in: source)
        XCTAssertTrue(point.contains(linked), String(point))
    }

    /// A press that goes to a place of a page goes to what stands there, and a page's
    /// first answer about it may be another thing: it has looked before it is read,
    /// once an act. A control's own press by its number waits for nothing.
    func testAPlaceOfAPageIsAskedAboutBeforeItIsRead() throws {
        let source = try helperSource()
        let ahead = try body(of: "private func askAhead(_ point: CGPoint, in snapshot: Snapshot) throws {", in: source)
        let steps = ["guard showsAPage(snapshot) else { return }", "_ = elementAtPoint(point, in: snapshot.app.pid)", "try OperatorHandHost.sleep(nanoseconds: MarkPin.lookedMs * 1_000_000)"].map { ahead.range(of: $0)?.lowerBound }
        XCTAssertEqual(steps.compactMap { $0 }.count, steps.count, String(ahead))
        XCTAssertEqual(steps.compactMap { $0 }, steps.compactMap { $0 }.sorted())
        for road in [
            "try askAhead(point, in: snapshot)\n                return try label(backgroundClickRecord(at: point, in: snapshot), in: snapshot, at: point)",
            "if let requestedPoint, RequestContext.current.checkedPress == nil { try askAhead(requestedPoint, in: snapshot) }",
            "if record != nil, requestedPoint == nil { try askAhead(point, in: snapshot) }\n            let shown = try travel(to: point, in: snapshot)\n            try Input.windowClick(",
        ] { XCTAssertTrue(source.contains(road), road) }
        let first = try XCTUnwrap(source.range(of: "try askAhead(requestedPoint, in: snapshot)")), chosen = try XCTUnwrap(source.range(of: "?? requestedPoint.flatMap { backgroundClickRecord(at: $0, in: snapshot) })"))
        XCTAssertLessThan(first.lowerBound, chosen.lowerBound)
        XCTAssertEqual(source.components(separatedBy: "askAhead(").count - 1, 4)
    }

    /// A control may be asked about for a while before it is said to be on top: what is
    /// written on it by then is read after that, as before a press of its own, and that
    /// its window is still behind the person is the last thing read before a button
    /// goes down in it.
    func testAWindowClickLooksLastWhetherItsWindowIsBehind() throws {
        let press = try body(of: "try Input.windowClick(at: point, button: button, count: count, modifiers: modifiers, snapshot: snapshot) {", in: try helperSource())
        let window = "try self.requireBackgroundWindow(snapshot, at: point)"
        XCTAssertEqual(press.components(separatedBy: window).count - 1, 2, String(press))
        let steps = [press.range(of: "try self.requireOnTop("), press.range(of: "let now = pressWords(record.element, shown: faceLabel(record.element))"),
                     press.range(of: "try PressCertainty.requireWords(now, read: read, guards: RequestContext.current.guards)"),
                     // Each press of a double click comes by here, and a yes was given to both.
                     press.range(of: "if RequestContext.current.guards == nil { RequestContext.current.pressedWords = nil }"),
                     press.range(of: window, options: .backwards)].compactMap { $0?.lowerBound }
        XCTAssertEqual(steps.count, 5, String(press))
        XCTAssertEqual(steps, steps.sorted())
    }

    func testTheElementsThatShowTheWordsOnlyInTheirTextAreTheCoresChoice() throws {
        let source = try helperSource()
        let shown = try body(of: "private func shownFaces(_ query: ElementQuery, in snapshot: Snapshot, guardWords: [String: [String]]?) -> [ElementFace] {", in: source)
        XCTAssertTrue(shown.contains("ReadingRefusal.shownOnly(query, among:"), String(shown))
        XCTAssertTrue(shown.contains("}, guardWords: guardWords)"), String(shown))
        // Both presses by words hand the person's confirmation words to the refusal (t-121849).
        XCTAssertEqual(source.components(separatedBy: "chosenIndex(query, in: snapshot, guardWords: confirmGuardWords(params[\"confirmGuard\"]))").count - 1, 2)
    }
}
