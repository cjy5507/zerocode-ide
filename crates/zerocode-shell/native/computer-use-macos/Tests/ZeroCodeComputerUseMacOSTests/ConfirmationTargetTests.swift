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

    /// The buttons a Return in `field`, in this element, may press.
    func sent(from field: Shown) -> [String] {
        ConfirmationTarget.formButtons(around: field, role: \.role, parent: \.around, children: \.inside, same: { $0 === $1 }, label: \.name)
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
        let words = ["payment": ["  order  "]], both = ConfirmationTarget.labels(focused: "Delivery address", defaultButton: "Order")
        XCTAssertEqual(both, "Delivery address\n\nOrder")
        XCTAssertEqual(confirmKind(of: both, words: words), "payment", "it is all that the button says")
        XCTAssertNil(confirmKind(of: "Order\n#1001\nShipped", words: words), "one row of a list says more")
    }

    /// A confirm fires what a Return fires there: a field's label cannot hide
    /// the dialog's "Pay", so the person's last step holds it behind them too.
    func testAConfirmIsReadWithTheDefaultButtonItFires() {
        XCTAssertEqual(ConfirmationTarget.secondaryActionLabels(action: "AXConfirm", label: "Card number", defaultButton: "Pay now"), "Card number\n\nPay now")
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
        XCTAssertEqual(ConfirmationTarget.secondaryActionLabels(action: raw, label: "Invoice 42", defaultButton: "Send"), "Invoice 42\n\nDelete")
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
        let named = Shown("AXLink", says: "Order now", presses: true, [Shown("AXStaticText", says: "$49"), Shown("AXStaticText", says: "Free delivery")])
        XCTAssertEqual(named.pressed(at: named.inside[0]), "$49\nOrder now")
    }

    /// A button is read by its name and by what is written on it: a page may
    /// name one for a screen reader and leave the "Pay" out of that name. What
    /// a control in it says is that one's own; a link is read by its name, for
    /// a card of goods says "buy" of itself.
    func testAButtonsNameDoesNotHideWhatIsWrittenOnIt() {
        for (title, says) in [("$49", nil), (nil, "$49")] as [(String?, String?)] {
            func holding(_ role: String, _ inside: Shown) -> Shown { Shown(role, title: title, says: says, presses: true, [Shown("AXGroup", [inside])]) }
            let button = holding("AXButton", Shown("AXStaticText", says: "Pay"))
            XCTAssertEqual(button.pressed(at: button), "$49\nPay")
            XCTAssertEqual(button.pressed(at: button, named: true), "$49\nPay")
            let toolbar = holding("AXButton", Shown("AXButton", says: "Pay", presses: true))
            XCTAssertEqual(toolbar.pressed(at: toolbar, named: true), "$49")
            let link = holding("AXLink", Shown("AXStaticText", says: "Pay"))
            XCTAssertEqual(link.pressed(at: link, named: true), "$49")
        }
        let whole = Shown("AXButton", title: "Pay $49", presses: true, [Shown("AXStaticText", says: "Pay"), Shown("AXStaticText", says: "$49")])
        XCTAssertEqual(whole.pressed(at: whole), "Pay $49", "once")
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

    /// Nor is a row named by its number asked about for the Delete in it,
    /// which its page titles it with; a control with no other words is.
    func testARowNamedItselfKeepsAnInnerControlsWordsOut() {
        func delete() -> Shown { Shown("AXButton", says: "Delete", presses: true) }
        let row = Shown("AXGroup", title: "report.pdf Delete", presses: true, [Shown("AXStaticText", says: "report.pdf"), delete()])
        XCTAssertEqual(row.pressed(at: row, named: true), "report.pdf")
        let bare = Shown("AXCell", title: "Delete", presses: true, [delete()])
        XCTAssertEqual(bare.pressed(at: bare, named: true), "Delete")
        let photo = Shown("AXButton", title: "Delete", says: "Photo 3", presses: true)
        XCTAssertEqual(photo.pressed(at: photo, named: true), "Delete\nPhoto 3")
        // A link is pressed whole: what a button in it says is its own act too.
        let pay = Shown("AXButton", title: "Pay", presses: true)
        let link = Shown("AXLink", title: "$49 Pay", presses: true, [Shown("AXStaticText", says: "$49"), pay])
        XCTAssertEqual(link.pressed(at: link, named: true), "$49 Pay\n$49")
    }

    /// Accessibility answers for a press on a word, a button or a link, named or
    /// not, and another control that says something. A press on a picture, a bare
    /// area or a page is asked about by what is drawn there.
    func testAWordAndAControlSpeakAndAPictureDoesNot() {
        func speaks(_ hit: Shown) -> Bool {
            ConfirmationTarget.speaks(hit: hit, read: { .init(role: $0.role, title: $0.title, says: $0.says, presses: $0.presses) }, parent: \.around, children: \.inside)
        }
        let icon = Shown("AXImage"), button = Shown("AXButton", presses: true, [icon])
        let row = Shown("AXGroup", presses: true, [Shown("AXStaticText", says: "Pay")])
        for hit in [Shown("AXStaticText", says: "Terms"), button, icon, row] { XCTAssertTrue(speaks(hit), hit.role) }
        let map = Shown("AXImage", says: "Map", presses: true), canvas = Shown("AXGroup")
        let page = Shown("AXWebArea", title: "Game", presses: true, [canvas])
        for hit in [map, canvas, page, Shown("AXWindow", title: "iPhone Mirroring"), Shown("AXScrollArea", presses: true)] { XCTAssertFalse(speaks(hit), hit.role) }
    }

    /// A click on a field, or on a word in one, only puts the cursor there; a
    /// button an editor holds is pressed by it as anywhere.
    func testAClickInAFieldTakesTheCursorAndOneOnAButtonInAnEditorPresses() {
        func cursor(_ hit: Shown) -> Bool {
            ConfirmationTarget.takesCursor(hit: hit, read: { .init(role: $0.role, title: $0.title, says: $0.says, presses: $0.presses) }, parent: \.around)
        }
        let word = Shown("AXStaticText", says: "Pay the rent"), drop = Shown("AXButton", title: "Delete", presses: true)
        let linked = Shown("AXStaticText", says: "Pay"), editor = Shown("AXTextArea", [word, drop, Shown("AXLink", presses: true, [linked])])
        for hit in [editor, word, Shown("AXTextField", title: "Transfer amount")] { XCTAssertTrue(cursor(hit), hit.name ?? hit.role) }
        for hit in [drop, linked, Shown("AXGroup")] { XCTAssertFalse(cursor(hit), hit.name ?? hit.role) }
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

    /// A Return in a page's field presses its form's own button, which no
    /// window names as its default: the buttons of the nearest box around the
    /// field that has any are read, and none of the rest of the page.
    func testAReturnInAPagesFieldIsReadWithTheButtonsOfItsForm() {
        let code = Shown("AXTextField", title: "CVC"), notes = Shown("AXTextArea", title: "Notes"), search = Shown("AXTextField", title: "Search")
        let nameless = Shown("AXButton", presses: true)
        let form = Shown("AXGroup", [Shown("AXGroup", [Shown("AXGroup", [code, nameless]), notes]), Shown("AXGroup", [Shown("AXButton", title: "Pay $49", presses: true)])])
        let head = Shown("AXGroup", [Shown("AXGroup", [search, Shown("AXButton", title: "Go", presses: true)]), Shown("AXButton", title: "Subscribe", presses: true)])
        let page = Shown("AXWebArea", title: "Shop", [head, form]), window = Shown("AXWindow", title: "Browser", [Shown("AXButton", title: "Delete tab", presses: true), page])
        XCTAssertEqual(window.sent(from: code), ["Pay $49"])
        XCTAssertEqual(window.sent(from: search), ["Go"])
        XCTAssertEqual(window.sent(from: notes), [], "a Return writes a line there")
        // A frame of its own, as a shop's card fields are, stands in the form around it.
        let card = Shown("AXTextField", title: "Card number"), frame = Shown("AXWebArea", title: "Card", [Shown("AXGroup", [card])])
        let outer = Shown("AXWebArea", title: "Shop", [Shown("AXGroup", [Shown("AXGroup", [frame]), Shown("AXButton", title: "Pay $49", presses: true)])])
        XCTAssertEqual(outer.sent(from: card), ["Pay $49"])
    }

    /// A page sends its form from what is ticked, chosen or stepped in it as from
    /// a field of one line; not from a link or a button, which hear the Return
    /// themselves, nor from a field of several lines.
    func testAReturnOnWhatIsTickedOrChosenIsReadWithTheButtonsOfItsForm() {
        for role in ["AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXSlider", "AXIncrementor", "AXDateTimeArea", "AXLink", "AXButton", "AXTextArea"] {
            let field = Shown(role, title: "Express")
            let form = Shown("AXWebArea", title: "Shop", [Shown("AXGroup", [Shown("AXGroup", [field]), Shown("AXButton", title: "Pay $49", presses: true)])])
            XCTAssertEqual(form.sent(from: field), ["AXLink", "AXButton", "AXTextArea"].contains(role) ? [] : ["Pay $49"], role)
        }
    }

    /// A window's own field has its window's default button, a page without a
    /// button sends nothing by one, and a box larger than a form is the page.
    func testAReturnElsewhereIsReadAsItWas() {
        let name = Shown("AXTextField", title: "Name")
        let sheet = Shown("AXWindow", title: "Rename", [Shown("AXGroup", [name, Shown("AXButton", title: "Delete", presses: true)])])
        XCTAssertEqual(sheet.sent(from: name), [])
        let word = Shown("AXTextField", title: "Word"), bare = Shown("AXWebArea", title: "Dictionary", [Shown("AXGroup", [word])])
        let window = Shown("AXWindow", title: "Browser", [Shown("AXButton", title: "Delete tab", presses: true), bare])
        XCTAssertEqual(window.sent(from: word), [])
        let query = Shown("AXTextField", title: "Filter"), lines = (0..<ConfirmationTarget.mostInAForm).map { Shown("AXStaticText", says: "line \($0)") }
        let list = Shown("AXWebArea", title: "Mail", [Shown("AXGroup", [query]), Shown("AXGroup", lines + [Shown("AXButton", title: "Delete", presses: true)])])
        XCTAssertEqual(list.sent(from: query), [])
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
        XCTAssertEqual(shown, "Search\n\nPlace order")
        let kind = confirmKind(of: shown, words: ["payment": ["pay", "place order"], "delete": ["delete"]])
        XCTAssertEqual(kind, "payment")
        XCTAssertEqual("\(kind ?? ""): \(shown ?? "")", "payment: Search\n\nPlace order", "as `confirmation_required` says it")
        XCTAssertNil(ConfirmationTarget.defaultButtonLabels(focused: nil as String?, window: nil,
                                                            button: { _ in "never" }, label: { $0 }),
                     "no focus and no window: nothing to read")
    }
}
