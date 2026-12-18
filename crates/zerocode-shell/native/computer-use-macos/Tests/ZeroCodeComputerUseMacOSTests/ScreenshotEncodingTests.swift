import CoreGraphics
import XCTest
@testable import ZeroCodeComputerUseMacOS
@testable import ZeroCodeComputerUseMacOSCore

final class ScreenshotEncodingTests: XCTestCase {
    private func image(width: Int = 23, height: Int = 17, change: Int? = nil, padding: Int = 0) throws -> CGImage {
        let stride = width * 4 + padding
        var bytes = [UInt8](repeating: 255, count: height * stride)
        if let change { bytes[(change / width) * stride + (change % width) * 4] -= 1 }
        let data = try XCTUnwrap(CGDataProvider(data: Data(bytes) as CFData))
        return try XCTUnwrap(CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32,
            bytesPerRow: stride, space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
            provider: data, decode: nil, shouldInterpolate: false, intent: .defaultIntent))
    }

    func testEveryRowAndTheLastPixelCountButPaddingDoesNot() throws {
        let digest = try XCTUnwrap(FrameDigest.of(image()))
        XCTAssertEqual(digest.count, 64)
        XCTAssertEqual(try FrameDigest.of(image(padding: 12)), digest)
        XCTAssertNotEqual(try FrameDigest.of(image(width: 17, height: 23)), digest)
        for index in [0, 193, 390] {
            XCTAssertNotEqual(try FrameDigest.of(image(change: index, padding: 4)), digest)
        }
    }

    func testCropHashesOnlyItsVisiblePixels() throws {
        let rect = CGRect(x: 7, y: 3, width: 5, height: 6)
        let original = try XCTUnwrap(image().cropping(to: rect))
        let outside = try XCTUnwrap(image(change: 2).cropping(to: rect))
        let inside = try XCTUnwrap(image(change: 8 * 23 + 11).cropping(to: rect))
        let digest = try XCTUnwrap(FrameDigest.of(original))
        XCTAssertEqual(FrameDigest.of(outside), digest)
        XCTAssertNotEqual(FrameDigest.of(inside), digest)
    }

    func testCacheReturnsTheEncodingNotTheLastScaleOrConditionalAnswer() throws {
        let calls = Box<Int>()
        let cache = ScreenshotEncoding { image, _ in
            calls.value = (calls.value ?? 0) + 1
            return boundedPngData(image)
        }
        let first = try XCTUnwrap(cache.payload(image(), pointsWidth: 23))
        XCTAssertFalse(first.repeated)
        let hit = try XCTUnwrap(cache.payload(image(padding: 8), pointsWidth: 11.5))
        XCTAssertEqual(calls.value, 1)
        XCTAssertTrue(hit.repeated)
        XCTAssertEqual(hit.scale, 2)
        XCTAssertEqual(hit.data, first.data)
        var answer: [String: Any] = [:]
        hit.attach(to: &answer, includeFormat: true)
        let screenshot = try XCTUnwrap(answer["screenshot"] as? [String: Any])
        XCTAssertEqual(screenshot["data"] as? String, first.data)
        XCTAssertEqual(screenshot["format"] as? String, "png")
        XCTAssertEqual(answer["unchanged"] as? Bool, true)
        hit.attach(to: &answer, ifChangedSince: first.frameDigest)
        XCTAssertTrue(answer["screenshot"] is NSNull)
        hit.attach(to: &answer, ifChangedSince: "different")
        XCTAssertEqual(answer["unchanged"] as? Bool, false)
        XCTAssertNotNil(answer["screenshot"] as? [String: Any])
        let changed = try XCTUnwrap(cache.payload(image(change: 390), pointsWidth: 23))
        XCTAssertEqual(calls.value, 2)
        XCTAssertFalse(changed.repeated)
        XCTAssertNotEqual(changed.frameDigest, first.frameDigest)
    }

    func testBoundedAndFullResolutionPNGsCannotShareAnEncoding() throws {
        let cache = ScreenshotEncoding()
        let wide = try image(width: 1600)
        let bounded = try XCTUnwrap(cache.payload(wide, pointsWidth: 800))
        let full = try XCTUnwrap(cache.payload(wide, pointsWidth: 800, mode: .fullPNG))
        XCTAssertFalse(full.repeated)
        XCTAssertEqual(bounded.frameDigest, full.frameDigest)
        XCTAssertLessThan(bounded.width, full.width)
        XCTAssertEqual(full.width, 1600)
    }

    func testDesktopMasksBeforeDigestAndKeepsTheImageUnlessExplicitlyConditional() throws {
        let display = DesktopScreen.Display(id: 7, bounds: CGRect(x: -100, y: 50, width: 100, height: 100), scale: 1, main: false)
        func capture(change: Int?, since: String? = nil) throws -> [String: Any] {
            let frame = DesktopScreen.Frame(image: try image(change: change), origin: CGPoint(x: -98, y: 60),
                                             pointsWidth: 23, pointsHeight: 17, display: display, displayIndex: 1)
            var params: [String: JSONValue] = ["ownRegion": .array([.array([.number(-98), .number(60), .number(1), .number(1)])])]
            params["ifChangedSince"] = since.map(JSONValue.string)
            return try DesktopScreen.answer(frame, params: params)
        }
        let first = try capture(change: nil)
        let digest = try XCTUnwrap(first["frameDigest"] as? String)
        let repeated = try capture(change: 0)
        XCTAssertEqual(repeated["frameDigest"] as? String, digest)
        XCTAssertEqual(repeated["unchanged"] as? Bool, true)
        XCTAssertNotNil((repeated["screenshot"] as? [String: Any])?["data"] as? String)
        XCTAssertTrue(try capture(change: 0, since: digest)["screenshot"] is NSNull)
        let changed = try capture(change: 390, since: digest)
        XCTAssertEqual(changed["unchanged"] as? Bool, false)
        XCTAssertNotNil((changed["screenshot"] as? [String: Any])?["data"] as? String)
    }
}
