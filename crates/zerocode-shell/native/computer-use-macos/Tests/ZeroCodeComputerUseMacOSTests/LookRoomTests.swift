import XCTest
@testable import ZeroCodeComputerUseMacOSCore

/// A window that holds more elements than a look may read (2026-12-23: on a
/// long page scrolled down, none of the controls on the screen had a number).
final class LookRoomTests: XCTestCase {
    /// Walks `elements` in order as a look does; what the page shows is asked
    /// of it after `long` of them.
    private func read(_ elements: Range<Int>, shown: Range<Int>, most: Int = 1_200, long: Int = 600) -> [Int] {
        var room = LookRoom<Int>(most: most), read: [Int] = []
        for element in elements where room.takes(element, after: read.count) {
            read.append(element)
            if read.count == long { room.keep(Set(shown.filter { $0 > element })) }
        }
        return read
    }

    func test_what_a_long_page_shows_is_read_however_far_down_it_stands() {
        let look = read(0..<9_000, shown: 7_000..<7_300)
        XCTAssertEqual(look.count, 1_200)
        XCTAssertEqual(look.filter { $0 >= 7_000 }, Array(7_000..<7_300))
        XCTAssertEqual(look.filter { $0 < 7_000 }, Array(0..<900), "and the rest from the top, in the room that is left")
    }

    func test_a_window_that_fits_is_read_whole() {
        XCTAssertEqual(read(0..<1_200, shown: 1_100..<1_200), Array(0..<1_200))
        XCTAssertEqual(read(0..<400, shown: 0..<400), Array(0..<400))
    }

    func test_the_top_of_a_long_page_is_read_as_before() {
        XCTAssertEqual(read(0..<9_000, shown: 0..<300), Array(0..<1_200))
    }

    func test_a_look_never_reads_more_than_it_may() {
        XCTAssertEqual(read(0..<9_000, shown: 2_000..<4_000).count, 1_200)
    }
}
