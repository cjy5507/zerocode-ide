import XCTest
@testable import ZeroCodeComputerUseMacOSCore

final class ConfirmGuardTests: XCTestCase {
    let words = ["payment": ["결제", "pay", "place order"], "transfer": ["이체", "transfer"], "delete": ["삭제", "delete"]]

    func testALabelAnswersToTheFirstKindInOrderThatMatches() {
        XCTAssertEqual(confirmKind(of: "Place Order", words: words), "payment")
        XCTAssertEqual(confirmKind(of: "지금 결제", words: words), "payment")
        XCTAssertEqual(confirmKind(of: "Transfer funds", words: words), "transfer")
        XCTAssertEqual(confirmKind(of: "Delete account", words: words), "delete")
        XCTAssertNil(confirmKind(of: "Cancel", words: words))
        XCTAssertNil(confirmKind(of: nil, words: words))
        XCTAssertNil(confirmKind(of: "Pay now", words: ["delete": ["delete"]]), "a kind the person turned off is not asked about")
    }

    /// The words are looked for as the window's table is (`guarded::folded`).
    func testAPhraseIsFoundHoweverItIsSplitAndAWordWithSpacesAroundItCountsWhole() {
        let words = ["payment": ["place order", "top up"], "transfer": [" wire "]]
        for label in ["Place\norder", "Place\u{a0}order", "Top-up"] { XCTAssertEqual(confirmKind(of: label, words: words), "payment", label) }
        for label in ["Wire", "Wire $500…"] { XCTAssertEqual(confirmKind(of: label, words: words), "transfer", label) }
        XCTAssertNil(confirmKind(of: "Wireless headphones", words: words))
    }

    /// A word with two spaces on each side is all the label says.
    func testAWordWithTwoSpacesAroundItCountsOnlyAsTheWholeLabel() {
        let words = ["payment": ["  order  "]]
        for label in ["Order", " ORDER… "] { XCTAssertEqual(confirmKind(of: label, words: words), "payment", label) }
        for label in ["Order history", "Your order", "Sort order"] { XCTAssertNil(confirmKind(of: label, words: words), label) }
    }

    /// A top-up is asked about however its button says it; a charger is none.
    func testATopUpIsAskedAboutAndAChargerIsNot() {
        let words = ["payment": ["충전"]]
        for label in ["충전", "충전해요", "충전선물하기", "자동충전 켜기", "충전기 말고 바로충전"] { XCTAssertEqual(confirmKind(of: label, words: words), "payment", label) }
        for label in ["고속충전기", "무선 충전식 스피커", "충전선 1m", "충전지"] { XCTAssertNil(confirmKind(of: label, words: words), label) }
    }

    /// A chord is read as the helper posts it: its key may stand before its
    /// modifiers.
    func testTheKeyOfAChordIsTheLastPartThatIsNoModifier() {
        XCTAssertTrue(firesDefaultButton("return+shift"))
        XCTAssertTrue(pressesFocusedControl("space+shift"))
        XCTAssertFalse(firesDefaultButton("shift"))
    }

    func testCommandWithADeleteKeyThrowsAway() {
        for chord in ["cmd+delete", "command+Backspace", "cmd+alt+shift+delete", "forwarddelete+cmd"] { XCTAssertTrue(throwsAway(chord), chord) }
        for chord in ["delete", "alt+backspace", "cmd+d"] { XCTAssertFalse(throwsAway(chord), chord) }
    }

    func testOnlyReturnOrEnterFiresTheDefaultButton() {
        XCTAssertTrue(firesDefaultButton("return"))
        XCTAssertTrue(firesDefaultButton("cmd+Enter"))
        XCTAssertFalse(firesDefaultButton("tab"))
        XCTAssertFalse(firesDefaultButton("cmd+r"))
    }

    func testOnlySpacePressesTheControlTheKeyboardIsOn() {
        XCTAssertTrue(pressesFocusedControl("space"))
        XCTAssertTrue(pressesFocusedControl("shift+Space"))
        XCTAssertFalse(pressesFocusedControl("return"))
        XCTAssertFalse(pressesFocusedControl("s"))
    }
}
