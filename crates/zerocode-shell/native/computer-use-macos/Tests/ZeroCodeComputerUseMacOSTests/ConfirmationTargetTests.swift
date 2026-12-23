import XCTest
@testable import ZeroCodeComputerUseMacOSCore

/// An element as the guard reads one, and what is in it.
private final class Shown {
    let role: String, title: String?, says: String?, presses: Bool, inside: [Shown]
    private(set) weak var around: Shown?
    var name: String? { title ?? says }

    init(_ role: String, title: String? = nil, says: String? = nil, presses: Bool = false, _ inside: [Shown] = []) {
        (self.role, self.title, self.says, self.presses, self.inside) = (role, title, says, presses, inside)
        inside.forEach { $0.around = self }
    }

    /// What a press at `hit`, in this element, is read as; `named` when it
    /// names that element itself, by its number or its words.
    func pressed(at hit: Shown, named: Bool = false) -> String? {
        ConfirmationTarget.pressLabels(
            hit: hit, shown: hit.name, named: named,
            read: { .init(role: $0.role, title: $0.title, says: $0.says, presses: $0.presses) },
            parent: \.around, children: \.inside
        )
    }
}

final class ConfirmationTargetTests: XCTestCase {
    func testAnUnreadableBackgroundControlCannotBorrowItsWindowsLabel() {
        XCTAssertNil(ConfirmationTarget.backgroundLabel(role: "AXWindow", actions: ["AXRaise"], label: "Checkout"))
        XCTAssertNil(ConfirmationTarget.backgroundLabel(role: "AXWebArea", actions: [], label: "Store"))
        XCTAssertNil(ConfirmationTarget.backgroundLabel(role: "AXButton", actions: ["AXPress"], label: nil))
        XCTAssertNil(ConfirmationTarget.backgroundLabel(role: "AXButton", actions: ["AXPress"], label: " \n"))
        XCTAssertEqual(ConfirmationTarget.backgroundLabel(role: "AXButton", actions: ["AXPress"], label: "Pay"), "Pay")
        XCTAssertEqual(ConfirmationTarget.backgroundLabel(role: "AXTextField", actions: [], label: "Address"), "Address")
    }

    /// A row a click chooses (a Finder row offers no press) is read by its own
    /// label before it is chosen behind the person; anything else without a
    /// press of its own stays unreadable, as it was (t-125705 D1).
    func testARowAClickChoosesIsReadByItsOwnLabel() {
        XCTAssertEqual(ConfirmationTarget.backgroundLabel(role: "AXRow", actions: [], label: "report-a.log", selectable: true), "report-a.log")
        XCTAssertNil(ConfirmationTarget.backgroundLabel(role: "AXRow", actions: [], label: "report-a.log"))
        XCTAssertNil(ConfirmationTarget.backgroundLabel(role: "AXRow", actions: [], label: nil, selectable: true))
        XCTAssertNil(ConfirmationTarget.backgroundLabel(role: "AXRow", actions: [], label: " ", selectable: true))
        // Asked only when nothing else made it readable.
        var asked = 0
        func selectable() -> Bool { asked += 1; return true }
        XCTAssertEqual(ConfirmationTarget.backgroundLabel(role: "AXButton", actions: ["AXPress"], label: "OK", selectable: selectable()), "OK")
        XCTAssertEqual(asked, 0)
    }

    func testAFieldLabelCannotHideTheWindowsDefaultButton() {
        XCTAssertEqual(ConfirmationTarget.labels(focused: "Delivery address", defaultButton: "Pay"), "Delivery address\nPay")
    }

    /// A confirm fires what a Return fires there: a field's label cannot hide
    /// the dialog's "Pay", so the person's last step holds it behind them too.
    func testAConfirmIsReadWithTheDefaultButtonItFires() {
        XCTAssertEqual(ConfirmationTarget.secondaryActionLabels(action: "AXConfirm", label: "Card number", defaultButton: "Pay now"), "Card number\nPay now")
        XCTAssertEqual(confirmKind(of: ConfirmationTarget.secondaryActionLabels(action: "AXConfirm", label: "Card number", defaultButton: "Pay now"),
                                   words: ["payment": ["pay"], "delete": ["delete"]]), "payment")
        XCTAssertEqual(ConfirmationTarget.secondaryActionLabels(action: "AXConfirm", label: nil, defaultButton: "Delete"), "Delete")
        // Closing a menu or stepping a value fires no default button.
        XCTAssertEqual(ConfirmationTarget.secondaryActionLabels(action: "AXCancel", label: "File", defaultButton: "Delete"), "File")
        XCTAssertEqual(ConfirmationTarget.secondaryActionLabels(action: "AXIncrement", label: "Copies", defaultButton: "Print"), "Copies")
    }

    /// An action an app named itself is read by its name: a row's "Delete".
    func testAnAppNamedActionIsReadByItsName() {
        let raw = "Name:Delete\nTarget:0x600000c2d0e0\nSelector:(null)"
        XCTAssertEqual(ConfirmationTarget.customActionName(raw), "Delete")
        XCTAssertEqual(ConfirmationTarget.customActionName("Archive"), "Archive")
        XCTAssertEqual(ConfirmationTarget.secondaryActionLabels(action: raw, label: "Invoice 42", defaultButton: "Send"), "Invoice 42\nDelete")
        XCTAssertEqual(confirmKind(of: ConfirmationTarget.secondaryActionLabels(action: raw, label: "Invoice 42", defaultButton: nil),
                                   words: ["delete": ["delete"]]), "delete")
    }

    func testASecondaryActionOnNothingReadableHasNoTarget() {
        XCTAssertNil(ConfirmationTarget.secondaryActionLabels(action: "AXIncrement", label: nil, defaultButton: "OK"))
        XCTAssertNil(ConfirmationTarget.secondaryActionLabels(action: "AXCancel", label: " \n", defaultButton: nil))
        XCTAssertNil(ConfirmationTarget.secondaryActionLabels(action: "AXConfirm", label: nil, defaultButton: " "))
    }

    /// A price beside "Pay" in one link is an element of its own, and the press
    /// on it is the link's: the words of the control around what was hit are
    /// read with its own, a line each.
    func testAPressIsReadByTheWordsOfTheControlItGoesTo() {
        let price = Shown("AXStaticText", says: "$49")
        let card = Shown("AXGroup", presses: true, [Shown("AXGroup", [price]), Shown("AXStaticText", says: "Pay")])
        XCTAssertEqual(card.pressed(at: price), "$49\nPay")
        XCTAssertEqual(confirmKind(of: card.pressed(at: price), words: ["payment": ["pay"]]), "payment")
        let amount = Shown("AXStaticText", says: "$49"), link = Shown("AXLink", title: "$49 Pay", presses: true, [amount, Shown("AXStaticText", says: "Pay")])
        XCTAssertEqual(link.pressed(at: amount), "$49\n$49 Pay")
        XCTAssertEqual(link.pressed(at: link), "$49 Pay", "once")
        // One that says what it is is read by that, not by all that is in it.
        let named = Shown("AXButton", says: "Order now", presses: true, [Shown("AXStaticText", says: "$49"), Shown("AXStaticText", says: "Free delivery")])
        XCTAssertEqual(named.pressed(at: named.inside[0]), "$49\nOrder now")
    }

    /// A row that is pressed whole and holds a Delete of its own: a press on
    /// the row's name presses the row, and only one on the Delete deletes. A
    /// page titles such a row with the Delete's word in it.
    func testAControlInsideAnotherKeepsItsWordsToItself() {
        for rowTitle in [nil, "report.pdf Delete"] {
            let delete = Shown("AXButton", says: "Delete", presses: true), name = Shown("AXStaticText", says: "report.pdf")
            let row = Shown("AXGroup", title: rowTitle, presses: true, [name, delete])
            XCTAssertEqual(row.pressed(at: name), "report.pdf")
            XCTAssertEqual(row.pressed(at: delete), "Delete")
        }
    }

    /// A click by number, or behind the person, names the control it presses,
    /// whose first words may be a price: it is asked about by all of them, as
    /// a click at a point is.
    func testAControlIsReadByAllItsWordsWhenItIsNamedItself() {
        let card = Shown("AXGroup", presses: true, [Shown("AXStaticText", says: "$49"), Shown("AXStaticText", says: "Pay")])
        let named = Shown("AXButton", title: "x", says: "Delete photo", presses: true)
        let page = Shown("AXWebArea", [card, named])
        XCTAssertEqual(page.pressed(at: card, named: true), "$49\nPay")
        XCTAssertEqual(page.pressed(at: named, named: true), "x\nDelete photo")
    }

    /// Neither the page's words nor a large area's are a control's: what was
    /// hit answers for itself there, as it did.
    func testAPageAndALargeAreaAreNotTheControl() {
        let word = Shown("AXStaticText", says: "Terms")
        let page = Shown("AXWebArea", title: "Checkout", presses: true, [Shown("AXGroup", [word]), Shown("AXStaticText", says: "Pay")])
        XCTAssertEqual(page.pressed(at: word), "Terms")
        let line = Shown("AXStaticText", says: "line 0")
        let area = Shown("AXGroup", presses: true, [line] + (1...ConfirmationTarget.mostInAControl).map { Shown("AXStaticText", says: "Pay \($0)") })
        XCTAssertEqual(area.pressed(at: line), "line 0")
    }

    /// A price card with a long list on it was judged by its first words again.
    /// A link is a control whatever it holds, and so is what a press names
    /// itself: each is read from its end, where its button's words stand.
    func testALongControlIsReadFromItsEnd() {
        func long(_ role: String) -> Shown {
            let list = (1...ConfirmationTarget.mostInAControl).map { Shown("AXStaticText", says: "Feature \($0)") }
            return Shown(role, presses: true, [Shown("AXStaticText", says: "$49")] + list + [Shown("AXStaticText", says: "Buy now")])
        }
        func pays(_ label: String?) -> Bool { confirmKind(of: label, words: ["payment": ["buy"]]) == "payment" }
        let link = long("AXLink"), card = long("AXGroup")
        XCTAssertTrue(pays(link.pressed(at: link.inside[0])))
        XCTAssertTrue(pays(card.pressed(at: card, named: true)))
        XCTAssertFalse(pays(card.pressed(at: card.inside[0])), "an area a point lies in")
    }

    /// Space presses the button the keyboard is on, and nothing on a field, a
    /// link or a page.
    func testSpaceReadsOnlyAControlItPresses() {
        for role in ["AXButton", "AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXMenuButton", "AXMenuItem", "AXDisclosureTriangle"] {
            XCTAssertEqual(ConfirmationTarget.keyLabels("space", focused: Shown(role, title: "Delete"), window: nil, role: \.role, button: { _ in nil }, label: \.name), "Delete", role)
        }
        for role in ["AXTextField", "AXTextArea", "AXLink", "AXWebArea", "AXRow"] {
            XCTAssertNil(ConfirmationTarget.keyLabels("space", focused: Shown(role, title: "Delete"), window: nil, role: \.role, button: { _ in nil }, label: \.name), role)
        }
        let window = Shown("AXWindow", title: "Order"), pay = Shown("AXButton", title: "Pay")
        XCTAssertNil(ConfirmationTarget.keyLabels("space", focused: nil, window: window, role: \.role, button: { _ in pay }, label: \.name), "a window's default button is no Space's")
        XCTAssertEqual(ConfirmationTarget.keyLabels("cmd+return", focused: nil, window: window, role: \.role, button: { _ in pay }, label: \.name), "Pay")
        XCTAssertNil(ConfirmationTarget.keyLabels("a", focused: pay, window: window, role: \.role, button: { _ in pay }, label: \.name))
    }

    func testMissingAndEmptyLabelsDoNotInventTargets() {
        XCTAssertNil(ConfirmationTarget.labels(focused: nil, defaultButton: ""))
        XCTAssertEqual(ConfirmationTarget.labels(focused: nil, defaultButton: "Delete"), "Delete")
        XCTAssertEqual(ConfirmationTarget.labels(focused: "Submit", defaultButton: nil), "Submit")
    }

    /// What a Return or an Enter would press is read in one order — a verb's
    /// key and a reflex run's key alike (t-120197): the window's default
    /// button found first, then the focused control's label, then the
    /// button's. A payment's default button answers to its kind, and the verb
    /// says `<kind>: <labels>` with the labels as they were read.
    func testAReturnReadsTheDefaultButtonFirstThenBothLabelsInOrder() {
        var asked: [String] = []
        let shown = ConfirmationTarget.defaultButtonLabels(
            focused: "search field", window: "order window",
            button: { (window: String) -> String? in
                asked.append("button of \(window)")
                return "order button"
            },
            label: { (element: String) -> String? in
                asked.append("label of \(element)")
                return ["search field": "Search", "order button": "Place order"][element]
            }
        )
        XCTAssertEqual(asked, ["button of order window", "label of search field", "label of order button"])
        XCTAssertEqual(shown, "Search\nPlace order")
        let kind = confirmKind(of: shown, words: ["payment": ["pay", "place order"], "delete": ["delete"]])
        XCTAssertEqual(kind, "payment")
        XCTAssertEqual("\(kind ?? ""): \(shown ?? "")", "payment: Search\nPlace order", "as `confirmation_required` says it")
        XCTAssertNil(ConfirmationTarget.defaultButtonLabels(focused: nil as String?, window: nil,
                                                            button: { _ in "never" }, label: { $0 }),
                     "no focus and no window: nothing to read")
    }
}
