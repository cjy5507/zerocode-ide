import AppKit
import XCTest
@testable import ZeroCodeComputerUseMacOSCore

final class DesktopTextTests: XCTestCase {
    /// A press on a picture is asked about by the line it lands on, or the
    /// nearest one, as a button's edge is not on its words; and by the button's
    /// other line, where its words stand one over the other.
    func testAPressOnAPictureGoesToTheNearestLineAndTheOnesOverAndUnderIt() {
        func line(_ text: String, middle: Double, _ y: Double, width: Double = 60) -> RecognizedLine {
            .init(text: text, confidence: 1, frame: CGRect(x: middle - width / 2, y: y, width: width, height: 20))
        }
        func pressed(_ x: Double, _ y: Double, _ lines: [RecognizedLine]) -> [String] {
            linesPressed(at: CGPoint(x: x, y: y), in: lines, reach: CGSize(width: 120, height: 30)).map(\.text)
        }
        let row = [line("Cancel", middle: 30, 0), line("Pay", middle: 130, 0)]
        XCTAssertEqual(pressed(30, 10, row), ["Cancel"])
        XCTAssertEqual(pressed(90, 30, row), ["Pay"])
        for stacked in [["Place", "order"], ["Pay", "$49.00"]] {
            let button = [line(stacked[0], middle: 100, 0, width: 40), line(stacked[1], middle: 101, 24), line("Total", middle: 100, 90)]
            for y in [10.0, 22, 40] { XCTAssertEqual(pressed(100, y, button), stacked, "\(y)") }
        }
        // A list's rows begin on one side, and are no two lines of one button.
        XCTAssertEqual(pressed(20, 10, [line("Rename the file", middle: 60, 0, width: 120), line("Delete", middle: 25, 24, width: 50)]), ["Rename the file"])
        XCTAssertEqual(pressed(100, 60, [line("Pay", middle: 100, 0)]), [], "past a button's reach")
        XCTAssertEqual(pressed(0, 0, []), [])
        // A drag that ends beside the words goes to them where it began in their
        // row, as a knob's track does; one from elsewhere scrolls or pans.
        func letGo(from x: Double, _ y: Double) -> [String] {
            linesPressed(at: CGPoint(x: 210, y: 10), from: CGPoint(x: x, y: y), in: [line("Slide to pay", middle: 100, 0, width: 100)],
                         reach: CGSize(width: 120, height: 30)).map(\.text)
        }
        XCTAssertEqual(letGo(from: -10, 10), ["Slide to pay"])
        XCTAssertEqual(letGo(from: -400, 10), ["Slide to pay"], "a track is longer than a button")
        XCTAssertEqual(letGo(from: 210, 400), [])
        // Let go of on the words themselves, it goes to them from anywhere: a
        // file dropped on a bin.
        XCTAssertEqual(linesPressed(at: CGPoint(x: 60, y: 90), from: CGPoint(x: 400, y: 300), in: [line("휴지통", middle: 60, 80)],
                                    reach: CGSize(width: 120, height: 30)).map(\.text), ["휴지통"])
    }

    func testAVisionBoxLandsOnTheScreenFromTheTopLeft() {
        // The top-left quarter of the image in Vision terms is x 0..0.5, y 0.5..1.
        let rect = recognizedTextRect(box: CGRect(x: 0, y: 0.5, width: 0.5, height: 0.5), origin: CGPoint(x: 100, y: 200), pointsWidth: 800, pointsHeight: 600)
        XCTAssertEqual(rect, CGRect(x: 100, y: 200, width: 400, height: 300))
        let whole = recognizedTextRect(box: CGRect(x: 0, y: 0, width: 1, height: 1), origin: .zero, pointsWidth: 10, pointsHeight: 20)
        XCTAssertEqual(whole, CGRect(x: 0, y: 0, width: 10, height: 20))
    }

    func testTextRenderedIntoAnImageIsReadBackWithItsPlace() throws {
        let width = 640, height = 160
        let rep = try XCTUnwrap(NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: width, pixelsHigh: height, bitsPerSample: 8, samplesPerPixel: 4,
            hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
        ))
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        NSColor.white.setFill()
        NSRect(x: 0, y: 0, width: width, height: height).fill()
        let attributes: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: 64, weight: .bold), .foregroundColor: NSColor.black]
        ("HELLO 123" as NSString).draw(at: NSPoint(x: 32, y: 40), withAttributes: attributes)
        NSGraphicsContext.restoreGraphicsState()
        let image = try XCTUnwrap(rep.cgImage)

        let lines = try recognizeText(in: image, origin: CGPoint(x: 1000, y: 500), pointsWidth: 640, pointsHeight: 160)
        let hello = try XCTUnwrap(lines.first { $0.text.uppercased().contains("HELLO") }, "lines: \(lines)")
        XCTAssertTrue(hello.text.contains("123"), hello.text)
        XCTAssertGreaterThan(hello.confidence, 0.3)
        XCTAssertTrue(CGRect(x: 1000, y: 500, width: 640, height: 160).contains(hello.frame), "\(hello.frame)")
        XCTAssertGreaterThan(hello.frame.width, 200)
        let pin = PixelTextPin(text: hello.text, frame: hello.frame, window: CGRect(x: 1000, y: 500, width: 640, height: 160), tolerance: 2, minimumConfidence: 0.8)
        let fresh = try recognizeText(in: image, origin: CGPoint(x: 1000, y: 500), pointsWidth: 640, pointsHeight: 160)
        XCTAssertTrue(pin.holds(lines: fresh, window: pin.window))
        XCTAssertFalse(pin.holds(lines: [], window: pin.window))
    }

    func testAQueryMatchesTheWayAPersonReads() {
        let button = ElementQuery(text: nil, role: "button", label: "buy now")
        XCTAssertTrue(button.matches(role: "AXButton", label: "Buy Now", value: nil, description: nil))
        XCTAssertTrue(button.matches(role: "AXButton", label: nil, value: nil, description: "Buy now, pay later"))
        XCTAssertFalse(button.matches(role: "AXLink", label: "Buy Now", value: nil, description: nil))
        XCTAssertFalse(button.matches(role: "AXButton", label: "Cancel", value: nil, description: nil))
        let total = ElementQuery(text: "total", role: nil, label: nil)
        XCTAssertTrue(total.matches(role: "AXStaticText", label: nil, value: "Total: $12", description: nil))
        XCTAssertTrue(total.matches(role: "AXStaticText", label: "Subtotal", value: nil, description: nil), "a person searching 'total' finds 'Subtotal'")
        XCTAssertFalse(total.matches(role: "AXStaticText", label: "Tax", value: "$1", description: nil))
        XCTAssertTrue(ElementQuery(text: " ", role: nil, label: "").isEmpty)
    }

    func testAClickByReadingChoosesOneControlPrefersTheExactReadingAndNamesTheRest() {
        let faces = [
            ElementFace(index: 3, role: "AXButton", label: "Save", value: nil, description: nil),
            ElementFace(index: 5, role: "AXButton", label: "Save As…", value: nil, description: nil),
            ElementFace(index: 8, role: "AXStaticText", label: nil, value: "Saved 3 notes", description: nil),
            ElementFace(index: 9, role: "AXButton", label: nil, value: nil, description: "Cancel"),
        ]
        // "save" reads three faces; the button that reads exactly "Save" wins.
        XCTAssertEqual(ElementQuery(text: "save", role: nil, label: nil).choose(among: faces), .one(3))
        // A role narrows before the exact reading is asked.
        XCTAssertEqual(ElementQuery(text: "save", role: "button", label: nil).choose(among: faces), .one(3))
        XCTAssertEqual(ElementQuery(text: "saved", role: nil, label: nil).choose(among: faces), .one(8))
        XCTAssertEqual(ElementQuery(text: nil, role: nil, label: "cancel").choose(among: faces), .one(9))
        XCTAssertEqual(ElementQuery(text: "print", role: nil, label: nil).choose(among: faces), .none)
        // Two buttons, neither reading the words whole: the press never guesses.
        XCTAssertEqual(ElementQuery(text: nil, role: "button", label: "sav").choose(among: faces), .many([faces[0], faces[1]]))
        XCTAssertEqual(ElementQuery(text: nil, role: "button", label: nil).choose(among: faces).self,
                       .many([faces[0], faces[1], faces[3]]))
        XCTAssertEqual(faces[1].said, "5 AXButton «Save As…»")
        XCTAssertEqual(ElementQuery(text: "Save", role: "button", label: nil).words, "--text «Save» --role button")
    }

    /// A heading as wide as its column is named by the short link in it, and
    /// was pressed at its middle, beside the link; a link is named by the
    /// picture in it, and the two were refused as two controls.
    func testOfTwoThatReadTheSameOneInTheOtherTheControlIsChosen() {
        let face = { (index: Int, role: String, label: String, inside: Int?) in
            ElementFace(index: index, role: role, label: label, value: nil, description: nil, inside: inside, offersPress: role == "AXLink")
        }
        let faces = [
            face(4, "AXHeading", "acme / rocket", nil), face(5, "AXLink", "acme / rocket", 4), face(6, "AXImage", "acme", 5),
            face(8, "AXHeading", "Rocket parts (12)", nil), face(9, "AXLink", "(12)", 8),
            face(11, "AXGroup", "Reviews", nil), face(12, "AXStaticText", "Reviews (3)", 11),
            face(14, "AXLink", "Home", nil), face(15, "AXLink", "Home", 14),
        ]
        let choose = { ElementQuery(text: $0, role: nil, label: nil).choose(among: faces) }
        XCTAssertEqual(choose("acme / rocket"), .one(5))
        XCTAssertEqual(choose("acme"), .one(5), "the picture alone reads it exactly")
        XCTAssertEqual(choose("Rocket parts"), .one(8), "words the heading alone says are pressed where they stand")
        XCTAssertEqual(choose("Reviews"), .one(12))
        XCTAssertEqual(choose("rocket"), .many([faces[1], faces[3]]), "another heading is another thing")
        XCTAssertEqual(choose("Home"), .many([faces[7], faces[8]]), "two that offer a press are two")
        XCTAssertEqual(ElementQuery(text: "acme", role: "heading", label: nil).choose(among: faces), .one(4), "asked for by its role")
    }

    func testNormalizedRoleMapsKnownPresentationAliasesWithoutBroadeningUnknownRoles() {
        let buttonQuery = ElementQuery(text: nil, role: "button", label: nil)
        XCTAssertTrue(buttonQuery.matches(role: "AXButton", label: "Save", value: nil, description: nil))
        let popupQuery = ElementQuery(text: nil, role: "pop-up button", label: nil)
        XCTAssertTrue(popupQuery.matches(role: "AXPopUpButton", label: "Choose", value: nil, description: nil))

        let textFieldQuery = ElementQuery(text: nil, role: "text field", label: nil)
        XCTAssertTrue(textFieldQuery.matches(role: "AXTextField", label: "Search", value: nil, description: nil))
        XCTAssertTrue(textFieldQuery.matches(role: "text field", label: "Search", value: nil, description: nil))
        XCTAssertFalse(textFieldQuery.matches(role: "AXSearchField", label: "Search", value: nil, description: nil))
        XCTAssertFalse(textFieldQuery.matches(role: "AXTextArea", label: "Search", value: nil, description: nil))

        let searchFieldQuery = ElementQuery(text: nil, role: "  Search  Field ", label: nil)
        XCTAssertTrue(searchFieldQuery.matches(role: "AXSearchField", label: "Search", value: nil, description: nil))

        let unknownQuery = ElementQuery(text: nil, role: "custom widget", label: nil)
        XCTAssertFalse(unknownQuery.matches(role: "customwidget", label: "Search", value: nil, description: nil))
        XCTAssertFalse(unknownQuery.matches(role: "AXCustomWidget", label: "Search", value: nil, description: nil))
        let unknownAxQuery = ElementQuery(text: nil, role: "AXCustomWidget", label: nil)
        XCTAssertFalse(unknownAxQuery.matches(role: "custom widget", label: "Search", value: nil, description: nil))
        XCTAssertFalse(unknownAxQuery.matches(role: "custom", label: "Search", value: nil, description: nil))
        XCTAssertFalse(ElementQuery(text: nil, role: "custom", label: nil).matches(role: "AXCustomWidget", label: "Search", value: nil, description: nil))
    }
}
