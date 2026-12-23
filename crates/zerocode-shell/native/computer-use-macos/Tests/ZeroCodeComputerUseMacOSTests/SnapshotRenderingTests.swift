import CoreGraphics
import XCTest
@testable import ZeroCodeComputerUseMacOSCore

final class SnapshotRenderingTests: XCTestCase {
    func testSkipsUnsupportedAdvertisedAttributes() {
        let advertised: Set<String> = ["AXRole", "AXChildren"]

        XCTAssertTrue(SnapshotRenderHeuristics.supportsAttribute("AXRole", advertisedAttributes: advertised))
        XCTAssertFalse(SnapshotRenderHeuristics.supportsAttribute("AXTitle", advertisedAttributes: advertised))
    }

    func testUnknownAttributeAdvertisementsStayPermissive() {
        XCTAssertTrue(SnapshotRenderHeuristics.supportsAttribute("AXTitle", advertisedAttributes: nil))
    }

    func testSecureTextMetadataOnlyProbesTextLikeRoles() {
        XCTAssertTrue(SnapshotRenderHeuristics.shouldProbeSecureTextMetadata(role: "AXTextField"))
        XCTAssertTrue(SnapshotRenderHeuristics.shouldProbeSecureTextMetadata(role: "AXSearchField"))
        XCTAssertFalse(SnapshotRenderHeuristics.shouldProbeSecureTextMetadata(role: "AXGroup"))
        XCTAssertFalse(SnapshotRenderHeuristics.shouldProbeSecureTextMetadata(role: "AXButton"))
    }

    func testElidesAnonymousWrappers() {
        let node = SnapshotRenderNode(role: "AXGroup", childCount: 1)

        XCTAssertTrue(SnapshotRenderHeuristics.shouldElide(node))
    }

    func testPreservesWebAreaContainersWithMultipleChildren() {
        let node = SnapshotRenderNode(role: "AXGroup", childCount: 3, webAreaDepth: 1)

        XCTAssertFalse(SnapshotRenderHeuristics.shouldElide(node))
    }

    func testRendersMarkdownLinksAndSuppressesTheirChildren() {
        let node = SnapshotRenderNode(role: "AXLink", linkText: "Skip [main]", url: "https://example.com/path")

        XCTAssertEqual(SnapshotRenderHeuristics.line(index: 7, node: node), "7 link [Skip \\[main\\]](https://example.com/path)")
        XCTAssertTrue(SnapshotRenderHeuristics.shouldSuppressChildren(node))
    }

    func testSuppressesChildrenForNamedCompactControls() {
        let button = SnapshotRenderNode(role: "AXButton", roleDescription: "button", label: "Install GitHub", childCount: 1)

        XCTAssertTrue(SnapshotRenderHeuristics.shouldSuppressChildren(button))
    }

    /// The title of an article in a list is a link in a heading, and the head
    /// of a closed section a button in one: folded, neither had a number.
    func testAHeadingIsNotFoldedOverWhatItHolds() {
        let heading = SnapshotRenderNode(role: "AXHeading", roleDescription: "heading", label: "Repository navigation", value: "2", childCount: 1)

        XCTAssertFalse(SnapshotRenderHeuristics.shouldSuppressChildren(heading))
        XCTAssertEqual(SnapshotRenderHeuristics.line(index: 5, node: heading), "5 heading Repository navigation")
        XCTAssertTrue(SnapshotRenderHeuristics.namedByWhatTheyHold.contains("AXHeading"), "its own text alone is still said once")
    }

    func testKeepsChildrenForRowsWithNestedControls() {
        let row = SnapshotRenderNode(role: "AXRow", roleDescription: "row", childCount: 3, rowSummary: "Liked Songs")

        XCTAssertFalse(SnapshotRenderHeuristics.shouldSuppressChildren(row))
    }

    private struct Part {
        var role: String
        var words: [String] = []
        var inside: [Part] = []

        static func text(_ words: String) -> Part { Part(role: "AXStaticText", words: [words]) }
        static func group(_ inside: Part...) -> Part { Part(role: "AXGroup", inside: inside) }
    }

    private func saysNothingMore(_ inside: Part..., than said: String...) -> Bool {
        SnapshotRenderHeuristics.saysNothingMore(inside, than: said) { ($0.role, $0.words, $0.inside) }
    }

    /// Chrome names a link by the text inside it and shows that text again
    /// below it: said twice, a press or a find by those words met two.
    func testALinkWhoseTextIsItsOwnNameSaysItOnce() {
        XCTAssertTrue(saysNothingMore(.text("Read the guide"), than: "Read the guide"))
        XCTAssertTrue(saysNothingMore(.group(.text("Read"), .group(.text("the guide"))), than: "Read the guide"))
        XCTAssertTrue(saysNothingMore(.text("Start page"), than: "Home", "Start page"), "its description is read too")
        XCTAssertTrue(saysNothingMore(than: "Read the guide"))
    }

    func testALinkThatHoldsAnythingElseShowsIt() {
        XCTAssertFalse(saysNothingMore(.text("Read the guide"), .text("12 min"), than: "Read the guide"))
        XCTAssertFalse(saysNothingMore(.text("Read the guide")))
        for role in ["AXImage", "AXButton", "AXHeading", "AXLink"] {
            XCTAssertFalse(saysNothingMore(Part(role: role, words: ["Read"]), than: "Read"), role)
        }
        XCTAssertFalse(saysNothingMore(Part(role: "AXGroup", words: ["Read"], inside: [.text("Read")]), than: "Read"), "a group with a name of its own")
        // A tree that holds itself ends.
        XCTAssertFalse(SnapshotRenderHeuristics.saysNothingMore([0], than: ["Read"]) { _ in ("AXGroup", [], [0]) })
    }

    private let window = CGRect(x: 0, y: 0, width: 800, height: 600)

    /// `count` rows of `height`, one under another from `top`, window-local.
    private func rows(_ count: Int, height: CGFloat = 30, from top: CGFloat) -> [CGRect?] {
        (0..<count).map { CGRect(x: 0, y: top + CGFloat($0) * height, width: 800, height: height) }
    }

    func testAScrolledListReadsTheRowsItShowsBesideItsFirstTwenty() {
        // Two hundred rows scrolled to the hundredth: 100 to 119 stand in the window.
        let whole = CGRect(x: 0, y: -3000, width: 800, height: 6000)

        XCTAssertEqual(
            SnapshotRenderHeuristics.rowsToRead(rows(200, from: -3000), list: whole, seen: window),
            Array(0..<20) + Array(100..<120)
        )
        // An app that gives a list the frame it shows in, not its whole length.
        XCTAssertEqual(
            SnapshotRenderHeuristics.rowsToRead(rows(200, from: -3000), list: window, seen: window),
            Array(100..<120)
        )
    }

    func testAListThatShowsMoreThanTwentyRowsReadsEveryOneItShows() {
        XCTAssertEqual(
            SnapshotRenderHeuristics.rowsToRead(rows(92, height: 10, from: 0), list: window, seen: window),
            Array(0..<60)
        )
    }

    func testAListsRowsUnderAScrollAreasEdgeAreNotShown() {
        // The list's scroll area starts 90 below the window's top: rows 30 to 32 are scrolled under what is above it.
        let area = CGRect(x: 0, y: 90, width: 800, height: 60)

        XCTAssertEqual(
            SnapshotRenderHeuristics.rowsToRead(rows(200, from: -900), list: CGRect(x: 0, y: -900, width: 800, height: 6000), seen: area),
            Array(0..<20) + [33, 34]
        )
    }

    func testAListOffTheScreenOrWithoutFramesReadsItsFirstTwenty() {
        let below = CGRect(x: 0, y: 700, width: 800, height: 6000)

        XCTAssertEqual(SnapshotRenderHeuristics.rowsToRead(rows(200, from: 700), list: below, seen: window), Array(0..<20))
        XCTAssertEqual(SnapshotRenderHeuristics.rowsToRead(Array(repeating: nil, count: 200), list: below, seen: window), Array(0..<20))
        XCTAssertEqual(SnapshotRenderHeuristics.rowsToRead(Array(repeating: nil, count: 3), list: nil, seen: window), [0, 1, 2])
        // A row with no height at the window's edge shows nothing.
        let edge = rows(20, from: 700) + [CGRect(x: 0, y: 600, width: 800, height: 0), CGRect(x: 0, y: 0, width: 800, height: 0)]
        XCTAssertEqual(SnapshotRenderHeuristics.rowsToRead(edge, list: below, seen: window), Array(0..<20))
    }

    func testFiltersNoisyActionsAndFormatsSecondaryActions() {
        let node = SnapshotRenderNode(
            role: "AXWindow",
            title: "Document",
            rawActions: ["AXPress", "AXShowMenu", "AXScrollToVisible", "AXZoomWindow"]
        )

        XCTAssertEqual(SnapshotRenderHeuristics.meaningfulActions(node.rawActions, role: node.role), ["AXZoomWindow"])
        XCTAssertEqual(SnapshotRenderHeuristics.line(index: 1, node: node), "1 window Document, Secondary Actions: zoom the window")
    }

    func testSuppressesHorizontalScrollWhenVerticalScrollExists() {
        let node = SnapshotRenderNode(
            role: "AXScrollArea",
            rawActions: ["AXScrollUpByPage", "AXScrollDownByPage", "AXScrollLeftByPage", "AXScrollRightByPage"]
        )

        XCTAssertEqual(SnapshotRenderHeuristics.meaningfulActions(node.rawActions, role: node.role), ["AXScrollUpByPage", "AXScrollDownByPage"])
    }

    func testTextFieldsKeepDistinctValueAndPlaceholder() {
        let node = SnapshotRenderNode(
            role: "AXTextField",
            roleDescription: "text field",
            label: "Address",
            value: "https://example.com",
            placeholder: "Search"
        )

        XCTAssertEqual(
            SnapshotRenderHeuristics.line(index: 3, node: node),
            "3 text field Address, Value: https://example.com, Placeholder: Search"
        )
    }

    func testStaticTextUsesCompactValueFormatting() {
        let node = SnapshotRenderNode(role: "AXStaticText", roleDescription: "text", value: "Home")

        XCTAssertEqual(SnapshotRenderHeuristics.line(index: 4, node: node), "4 text Home")
    }

    func testRowSummaryBecomesName() {
        let node = SnapshotRenderNode(role: "AXRow", roleDescription: "row", rowSummary: "General Settings Enabled")

        XCTAssertEqual(SnapshotRenderHeuristics.line(index: 9, node: node), "9 row General Settings Enabled")
    }

    func testCompactsLargeBrowserTabStripsToSelectedTab() {
        let parent = SnapshotRenderNode(role: "AXScrollArea", roleDescription: "tab bar")
        let children = (0..<12).map { index in
            SnapshotRenderNode(
                role: "AXRadioButton",
                roleDescription: "tab",
                title: "Tab \(index)",
                traits: index == 7 ? ["selected"] : []
            )
        }

        let compaction = SnapshotRenderHeuristics.tabStripCompaction(parent: parent, children: children)

        XCTAssertEqual(compaction, SnapshotTabStripCompaction(retainedIndexes: [7], omittedCount: 11))
    }

    func testInfersLargeBrowserTabStripFromScrollAreaChildren() {
        let parent = SnapshotRenderNode(role: "AXScrollArea", roleDescription: "scroll area")
        let children = (0..<12).map { index in
            SnapshotRenderNode(
                role: "AXRadioButton",
                roleDescription: "tab",
                title: "Tab \(index)",
                traits: index == 11 ? ["selected"] : []
            )
        }

        let compaction = SnapshotRenderHeuristics.tabStripCompaction(parent: parent, children: children)

        XCTAssertEqual(compaction, SnapshotTabStripCompaction(retainedIndexes: [11], omittedCount: 11))
    }

    func testUsesOneValueAsSelectedBrowserTabFallback() {
        let parent = SnapshotRenderNode(role: "AXScrollArea", roleDescription: "scroll area")
        let children = (0..<12).map { index in
            SnapshotRenderNode(
                role: "AXRadioButton",
                roleDescription: "tab",
                title: "Tab \(index)",
                value: index == 4 ? "1" : "0"
            )
        }

        let compaction = SnapshotRenderHeuristics.tabStripCompaction(parent: parent, children: children)

        XCTAssertEqual(compaction, SnapshotTabStripCompaction(retainedIndexes: [4], omittedCount: 11))
    }

    func testKeepsLargeTabCollectionsWithoutActiveTabExpanded() {
        let parent = SnapshotRenderNode(role: "AXGroup")
        let children = (0..<12).map { index in
            SnapshotRenderNode(role: "AXTab", title: "Tab \(index)", value: "0")
        }

        XCTAssertNil(SnapshotRenderHeuristics.tabStripCompaction(parent: parent, children: children))
    }

    func testKeepsLargeNonBrowserTabCollectionsExpanded() {
        let parent = SnapshotRenderNode(role: "AXGroup")
        let children = (0..<12).map { index in
            SnapshotRenderNode(
                role: "AXRadioButton",
                roleDescription: "tab",
                title: "Pane \(index)",
                traits: index == 2 ? ["selected"] : []
            )
        }

        XCTAssertNil(SnapshotRenderHeuristics.tabStripCompaction(parent: parent, children: children))
    }

    func testReadsNothingInABoxThatIsNoTabStrip() {
        var read = false
        XCTAssertNil(SnapshotRenderHeuristics.tabStripCompaction(parent: SnapshotRenderNode(role: "AXGroup"), children: { read = true; return [] }()))
        XCTAssertFalse(read)
    }

    func testKeepsSmallTabGroupsExpanded() {
        let parent = SnapshotRenderNode(role: "AXTabGroup", roleDescription: "tab group")
        let children = (0..<3).map { index in
            SnapshotRenderNode(
                role: "AXRadioButton",
                roleDescription: "tab",
                title: "Pane \(index)",
                traits: index == 1 ? ["selected"] : []
            )
        }

        XCTAssertNil(SnapshotRenderHeuristics.tabStripCompaction(parent: parent, children: children))
    }
}
