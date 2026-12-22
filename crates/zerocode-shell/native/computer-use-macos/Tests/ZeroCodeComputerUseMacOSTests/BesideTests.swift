import CoreGraphics
import XCTest
@testable import ZeroCodeComputerUseMacOSCore

/// Whose each control of one name is (2026-12-23: on a shelf of a page, every
/// 「담기」 read alike, so a look gave none of them a number).
final class BesideTests: XCTestCase {
    private func ids(_ names: [String]) -> [Int] { names.map(\.hashValue) }

    /// A page as a look reads it: `("shelf/hat", "button 담기")` is a control,
    /// `("shelf/hat", "모자")` words, and each stands in the elements its path names.
    private func whose(_ page: [(String, String)]) -> [String] {
        let look = page.enumerated().map { at, one in
            let control = one.1.hasPrefix("button")
            return Beside.Read(
                path: ids(["page"] + one.0.split(separator: "/").map(String.init) + ["\(at)"]),
                control: control ? one.1 : nil,
                says: control ? String(one.1.dropFirst("button ".count)) : one.1
            )
        }
        let whose = Beside.whose(look)
        return look.indices.filter { look[$0].control != nil }.map { at in (whose[at] ?? []).map { page[$0].1 }.joined(separator: " ") }
    }

    func test_a_button_under_every_thing_on_a_shelf_is_told_by_its_card() {
        XCTAssertEqual(whose([
            ("shelf/shoes", "운동화"), ("shelf/shoes", "59,000원"), ("shelf/shoes/foot", "button 담기"),
            ("shelf/hat", "모자"), ("shelf/hat", "19,000원"), ("shelf/hat/foot", "button 담기"),
        ]), ["운동화 59,000원", "모자 19,000원"])
    }

    func test_a_control_alone_of_its_name_says_nothing_more() {
        XCTAssertEqual(whose([("shelf/hat", "모자"), ("shelf/hat", "button 담기"), ("foot", "button 결제")]), ["", ""])
    }

    func test_what_a_control_holds_and_what_was_said_already_is_not_said_of_its_card() {
        XCTAssertEqual(whose([
            ("a", "모자"), ("a", "모자"), ("a", "button 담기"),
            ("b", "양말"), ("b", "button 담기"),
        ]), ["모자", "양말"])
        let look = [
            Beside.Read(path: ids(["a", "1"]), control: "link", says: nil), Beside.Read(path: ids(["a", "1", "2"]), control: nil, says: "안의 말"),
            Beside.Read(path: ids(["b", "3"]), control: "link", says: nil), Beside.Read(path: ids(["b", "4"]), control: nil, says: "곁의 말"),
        ]
        XCTAssertEqual(Beside.whose(look), [2: [3]])
    }

    /// Cards drawn in boxes the tree leaves out: every piece stands in one element.
    private func laidOut(_ pieces: [(String, CGRect)]) -> [String] {
        let look = pieces.enumerated().map { at, one in
            let control = one.0.hasPrefix("button")
            return Beside.Read(path: [-1, at], control: control ? one.0 : nil, says: control ? nil : one.0, frame: one.1)
        }
        let whose = Beside.whose(look)
        return look.indices.filter { look[$0].control != nil }.map { at in (whose[at] ?? []).map { pieces[$0].0 }.joined(separator: " ") }
    }
    private let goods = ["운동화", "모자", "양말", "장갑", "우산"]

    func test_cards_without_boxes_are_parted_by_the_pages_own_spacing() {
        let grid = goods.enumerated().flatMap { at, name -> [(String, CGRect)] in
            let x = CGFloat(at % 3) * 160, y = CGFloat(at / 3) * 200 + 100
            return [(name, CGRect(x: x, y: y, width: 60, height: 20)), ("원", CGRect(x: x, y: y + 24, width: 40, height: 20)), ("button 담기", CGRect(x: x, y: y + 50, width: 50, height: 24))]
        }
        XCTAssertEqual(laidOut([("오늘의 물건", CGRect(x: 0, y: 20, width: 480, height: 40))] + grid + [("맨 아래", CGRect(x: 0, y: 600, width: 480, height: 20))]), goods.map { "\($0) 원" })
        let hearts = goods.enumerated().flatMap { at, name -> [(String, CGRect)] in
            let y = CGFloat(at) * 300
            return [("button 좋아요", CGRect(x: 200, y: y, width: 24, height: 24)), ("사진", CGRect(x: 0, y: y, width: 240, height: 220)), (name, CGRect(x: 0, y: y + 226, width: 60, height: 20))]
        }
        XCTAssertEqual(laidOut(hearts), goods.map { "사진 \($0)" }, "the control first, one card under another")
        let rows = goods.enumerated().flatMap { at, name -> [(String, CGRect)] in
            [(name, CGRect(x: 0, y: CGFloat(at) * 30, width: 60, height: 20)), ("button 삭제", CGRect(x: 700, y: CGFloat(at) * 30, width: 40, height: 20))]
        }
        XCTAssertEqual(laidOut(rows), goods, "a name at one end of a row, its button at the other")
    }

    func test_a_card_without_the_button_is_not_said_to_be_its_neighbours() {
        let some = goods.enumerated().flatMap { at, name -> [(String, CGRect)] in
            let x = CGFloat(at) * 160
            let said = [(name, CGRect(x: x, y: 100, width: 60, height: 20)), ("원", CGRect(x: x, y: 124, width: 40, height: 20))]
            return at == 2 ? said : said + [("button 옵션", CGRect(x: x, y: 150, width: 50, height: 24))]
        }
        XCTAssertEqual(laidOut(some), ["운동화 원", "모자 원", "장갑 원", "우산 원"])
    }

    func test_what_a_page_says_and_does_not_draw_parts_no_cards() {
        let spoken = goods.enumerated().flatMap { at, name -> [(String, CGRect)] in
            let y = CGFloat(at) * 100
            return [(name, CGRect(x: 0, y: y, width: 60, height: 20)), ("정가", CGRect(x: -9999, y: y, width: 40, height: 20)), ("원", CGRect(x: 0, y: y + 24, width: 40, height: 20)), ("button 담기", CGRect(x: 0, y: y + 48, width: 50, height: 24))]
        }
        XCTAssertEqual(laidOut(spoken), goods.map { "\($0) 정가 원" })
    }

    func test_cards_that_cannot_be_parted_surely_are_not_guessed_at() {
        let even = goods.enumerated().flatMap { at, name -> [(String, CGRect)] in
            let y = CGFloat(at) * 80
            return at % 2 == 0 ? [(name, CGRect(x: 0, y: y, width: 60, height: 20)), ("button 담기", CGRect(x: 0, y: y + 60, width: 60, height: 20))]
                : [("button 담기", CGRect(x: 0, y: y, width: 60, height: 20)), (name, CGRect(x: 0, y: y + 60, width: 60, height: 20))]
        }
        XCTAssertEqual(Set(laidOut(even)), [""])
    }

    func test_a_picture_is_what_a_card_is_told_by_only_where_nothing_else_is() {
        let look = [
            Beside.Read(path: ids(["a", "1"]), control: nil, says: "/s062934786_1.jpg", picture: true), Beside.Read(path: ids(["a", "2"]), control: nil, says: "모자"), Beside.Read(path: ids(["a", "3"]), control: "button 담기", says: "담기"),
            Beside.Read(path: ids(["b", "4"]), control: nil, says: "양말 사진", picture: true), Beside.Read(path: ids(["b", "5"]), control: "button 담기", says: "담기"),
        ]
        XCTAssertEqual(Beside.whose(look), [2: [1], 4: [3]])
    }

    func test_two_of_a_name_in_one_card_have_no_card_of_their_own() {
        XCTAssertEqual(whose([("a", "모자"), ("a", "button 담기"), ("a", "button 담기")]), ["", ""])
    }

    func test_a_long_card_is_told_by_its_first_words() {
        let long = (0..<30).map { ("a", "설명 \($0)") }
        let told = whose([("a", "button 담기")] + long + [("b", "button 담기")])[0]
        XCTAssertTrue(told.hasPrefix("설명 0 설명 1"))
        XCTAssertLessThan(told.count, Beside.most * 2)
    }

    func test_a_place_is_its_letters_so_a_price_that_ticks_does_not_move_it() {
        XCTAssertEqual(Beside.place("비트코인 135,200,000원 ▲1.2%"), Beside.place("비트코인 135,190,500원 ▼0.4%"))
        XCTAssertNotEqual(Beside.place("비트코인 135,200,000원"), Beside.place("이더리움 4,100,000원"))
    }
}
