import CoreGraphics
import CryptoKit
import Foundation
import ZeroCodeComputerUseMacOSCore

/// Hash before resizing. A caret can disappear in the scaled PNG. Ignore
/// stride padding (including the pixels beside a crop), never a visible row.
enum FrameDigest {
    static func of(_ image: CGImage) -> String? {
        let stride = image.bytesPerRow
        let rowBytes = image.width * (image.bitsPerPixel / 8)
        guard rowBytes > 0, image.bitsPerPixel.isMultiple(of: 8), rowBytes <= stride,
              image.height > 0, let data = image.dataProvider?.data,
              CFDataGetLength(data) >= (image.height - 1) * stride + rowBytes,
              let base = CFDataGetBytePtr(data) else { return nil }
        var hash = SHA256()
        let layout = [image.width, image.height, image.bitsPerComponent, image.bitsPerPixel, Int(image.bitmapInfo.rawValue)]
        layout.withUnsafeBytes { hash.update(bufferPointer: $0) }
        if let profile = image.colorSpace?.copyICCData() {
            hash.update(data: profile as Data)
        }
        if stride == rowBytes {
            hash.update(bufferPointer: UnsafeRawBufferPointer(start: base, count: stride * image.height))
        } else {
            for y in 0..<image.height {
                hash.update(bufferPointer: UnsafeRawBufferPointer(start: base + y * stride, count: rowBytes))
            }
        }
        return hash.finalize().map { String(format: "%02x", $0) }.joined()
    }
}

/// Only the most recent encoding lives here, never the source image, its
/// coordinates or a request's conditional answer. The helper only writes
/// lossless PNG: the budget's long edge or the unbounded image.
final class ScreenshotEncoding: @unchecked Sendable {
    static let shared = ScreenshotEncoding()
    enum Mode { case boundedPNG, fullPNG }
    private let lock = NSLock()
    private var last: (digest: String, mode: Mode, data: String, width: Int, height: Int)?
    private let encode: @Sendable (CGImage, Mode) -> BoundedPNG?

    init(encode: @escaping @Sendable (CGImage, Mode) -> BoundedPNG? = { image, mode in
        mode == .boundedPNG ? boundedPngData(image) : encodePng(image)
    }) {
        self.encode = encode
    }

    func payload(_ image: CGImage, pointsWidth: CGFloat, mode: Mode = .boundedPNG) -> ScreenshotPayload? {
        let digest = FrameDigest.of(image)
        if let digest, let cached = lock.withLock({ last }), cached.digest == digest, cached.mode == mode {
            return ScreenshotPayload(data: cached.data, width: cached.width, height: cached.height,
                                     scale: desktopScreenshotScale(pixelWidth: cached.width, pointsWidth: pointsWidth),
                                     frameDigest: digest, repeated: true)
        }
        guard let png = encode(image, mode) else { return nil }
        let data = png.data.base64EncodedString()
        lock.withLock { last = digest.map { ($0, mode, data, png.width, png.height) } }
        return ScreenshotPayload(data: data, width: png.width, height: png.height,
                                 scale: desktopScreenshotScale(pixelWidth: png.width, pointsWidth: pointsWidth),
                                 frameDigest: digest, repeated: false)
    }
}

struct ScreenshotPayload {
    let data: String
    let width: Int
    let height: Int
    let scale: Double
    let frameDigest: String?
    let repeated: Bool

    func attach(to answer: inout [String: Any], ifChangedSince: String? = nil, includeFormat: Bool = false) {
        if let frameDigest {
            answer["frameDigest"] = frameDigest
            answer["unchanged"] = ifChangedSince.map { $0 == frameDigest } ?? repeated
            if ifChangedSince == frameDigest {
                answer["screenshot"] = NSNull()
                return
            }
        }
        var picture: [String: Any] = ["data": data, "width": width, "height": height, "scale": scale]
        if includeFormat { picture["format"] = "png" }
        answer["screenshot"] = picture
    }
}
