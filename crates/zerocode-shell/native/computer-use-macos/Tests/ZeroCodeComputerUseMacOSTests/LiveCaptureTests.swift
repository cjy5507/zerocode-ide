import CoreGraphics
import CoreVideo
import XCTest
@testable import ZeroCodeComputerUseMacOS
@testable import ZeroCodeComputerUseMacOSCore

final class LiveCaptureTests: XCTestCase {
    func testOnlyAFreshCompletePostActFrameCanReplaceACapture() throws {
        let display = EyeGeometry(displayId: "7", originX: -64, originY: 0, width: 64, height: 48, scale: 1, orientation: .up)
        var book = ReflexCaptureBook(opened: display, generation: 1)
        let now: UInt64 = 1_000_000_000
        let acted = now - 20_000_000
        func frame(_ seq: UInt64, at time: UInt64?) -> ReflexCapture {
            book.delivered(extent: .init(width: 64, height: 48), colorSpace: .srgb, dirty: true,
                           repaintSeq: seq, capturedNs: time, deliveredNs: now, now: display)
        }
        func allowed(_ capture: ReflexCapture, complete: UInt64? = nil) -> Bool {
            ScreenEye.reusable(capture, completeNs: complete ?? capture.capturedHostNs,
                               afterNs: acted, actSeq: 3, nowNs: now)
        }
        XCTAssertFalse(allowed(frame(3, at: acted + 1)), "the repaint must advance")
        XCTAssertFalse(allowed(frame(4, at: acted - 1)), "a queued frame arrives late")
        XCTAssertFalse(allowed(frame(4, at: acted)))
        XCTAssertFalse(allowed(frame(4, at: nil)))
        XCTAssertFalse(allowed(frame(4, at: now + 1)))
        XCTAssertFalse(allowed(frame(4, at: now), complete: acted - 1), "idle cannot renew pre-act pixels")
        XCTAssertTrue(allowed(frame(4, at: acted + 1)))
        XCTAssertFalse(ScreenEye.reusable(frame(5, at: now), completeNs: now - 100_000_000,
                                           afterNs: 0, actSeq: nil, nowNs: now))
        XCTAssertFalse(allowed(try XCTUnwrap(book.interrupted(capturedNs: now, deliveredNs: now))))
        XCTAssertFalse(allowed(try XCTUnwrap(book.read(open: false, now: display))))
    }

    func testForegroundNeedsAnUncoveredWindowAndNoExclusions() {
        let bounds = CGRect(x: -300, y: 20, width: 240, height: 120)
        let target: [String: Any] = [kCGWindowLayer as String: 0, kCGWindowOwnerPID as String: pid_t(7),
            kCGWindowNumber as String: CGWindowID(4), kCGWindowIsOnscreen as String: true,
            kCGWindowAlpha as String: CGFloat(1), kCGWindowSharingState as String: 1,
            kCGWindowBounds as String: bounds.dictionaryRepresentation]
        let corner = CGRect(x: -61, y: 139, width: 10, height: 10)
        let overlay: [String: Any] = [kCGWindowLayer as String: 20, kCGWindowBounds as String: corner.dictionaryRepresentation]
        func visible(_ rows: [[String: Any]], front: pid_t? = 7, excluded: [CGRect] = []) -> CGWindowID? {
            ForegroundWindow.clear(pid: 7, front: front, rows: rows, leftOut: LeftOut(rects: excluded))?.id
        }
        XCTAssertEqual(visible([target]), 4)
        XCTAssertNil(visible([target], front: 8))
        XCTAssertNil(visible([target], front: nil))
        XCTAssertNil(visible([], front: 7))
        XCTAssertNil(visible([overlay, target]), "even one covered pixel requires a window capture")
        XCTAssertNil(visible([target], excluded: [corner]))
        XCTAssertNil(visible([[:], target]))
        var other = target
        other[kCGWindowNumber as String] = CGWindowID(5)
        XCTAssertNotEqual(visible([other, target]), 4, "a sibling window can cover the target")
        other[kCGWindowSharingState as String] = 0
        XCTAssertNil(visible([other]))
        other = target
        other[kCGWindowAlpha as String] = CGFloat(0.99)
        XCTAssertNil(visible([other]))
        other = target
        other[kCGWindowIsOnscreen as String] = false
        XCTAssertNil(visible([other]))
    }

    func testLiveBufferCropUsesDisplayLocalPixels() throws {
        var buffer: CVPixelBuffer?
        XCTAssertEqual(CVPixelBufferCreate(nil, 128, 96, kCVPixelFormatType_32BGRA, nil, &buffer), kCVReturnSuccess)
        let image = try XCTUnwrap(ScreenEye.image(try XCTUnwrap(buffer)))
        let area = CGRect(x: -64, y: 0, width: 64, height: 48)
        let pixels = try XCTUnwrap(desktopRegionInPixels(region: CGRect(x: -54, y: 12, width: 3, height: 7),
                                                        displayBounds: area, pixelWidth: image.width))
        XCTAssertEqual(pixels, CGRect(x: 20, y: 24, width: 6, height: 14))
        let crop = try XCTUnwrap(image.cropping(to: pixels))
        XCTAssertEqual(crop.width, 6)
        XCTAssertEqual(crop.height, 14)
    }

    func testAWindowCannotBorrowPartialPixelsFromOutsideItsEdges() {
        let area = CGRect(x: -64, y: 0, width: 64, height: 48)
        let window = CGRect(x: -54, y: 12, width: 20, height: 14)
        XCTAssertEqual(ForegroundWindow.windowPixels(window, in: area, width: 32, height: 24),
                       CGRect(x: 5, y: 6, width: 10, height: 7))
        XCTAssertNil(ForegroundWindow.windowPixels(window.offsetBy(dx: -1, dy: 0), in: area, width: 32, height: 24))
        XCTAssertNil(ForegroundWindow.windowPixels(window.offsetBy(dx: 40, dy: 0), in: area, width: 32, height: 24))
    }
}
