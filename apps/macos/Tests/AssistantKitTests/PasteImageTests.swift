@testable import AssistantKit
import CoreGraphics
import Foundation
import ImageIO
import Testing

@Suite(.serialized) struct PasteImageTests {
    private func raster(width: Int, height: Int) throws -> CGImage {
        var pixels = Data(count: width * height * 4)
        var seed: UInt64 = 0x91B0_CEB8_D14A_3F52
        func next() -> UInt8 {
            seed ^= seed << 13
            seed ^= seed >> 7
            seed ^= seed << 17
            return UInt8(truncatingIfNeeded: seed >> 24)
        }
        pixels.withUnsafeMutableBytes { (bytes: UnsafeMutableRawBufferPointer) in
            for at in stride(from: 0, to: bytes.count, by: 4) {
                bytes[at] = next()
                bytes[at + 1] = next()
                bytes[at + 2] = next()
                bytes[at + 3] = 255
            }
        }
        let provider = try #require(CGDataProvider(data: pixels as CFData))
        return try #require(CGImage(
            width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
            space: CGColorSpace(name: CGColorSpace.sRGB)!,
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
            provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent,
        ))
    }

    private func noisyRGBA16(width: Int, height: Int) throws -> CGImage {
        var pixels = Data(count: width * height * 8)
        var seed: UInt64 = 0x1234_5678_9ABC_DEF0
        pixels.withUnsafeMutableBytes { (bytes: UnsafeMutableRawBufferPointer) in
            for at in bytes.indices {
                seed ^= seed << 13
                seed ^= seed >> 7
                seed ^= seed << 17
                bytes[at] = UInt8(truncatingIfNeeded: seed)
            }
        }
        let provider = try #require(CGDataProvider(data: pixels as CFData))
        return try #require(CGImage(
            width: width, height: height, bitsPerComponent: 16, bitsPerPixel: 64, bytesPerRow: width * 8,
            space: CGColorSpace(name: CGColorSpace.sRGB)!,
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue).union(.byteOrder16Big),
            provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent,
        ))
    }

    private func encoded(_ image: CGImage, type: String, options: [CFString: Any] = [:]) throws -> Data {
        let data = NSMutableData()
        let destination = try #require(CGImageDestinationCreateWithData(data, type as CFString, 1, nil))
        CGImageDestinationAddImage(destination, image, options as CFDictionary)
        try #require(CGImageDestinationFinalize(destination))
        return data as Data
    }

    private func pngReference(_ input: Data, limit: Int) throws -> Data {
        let source = try #require(CGImageSourceCreateWithData(input as CFData, nil))
        // Match the size check before decoding. Reading properties can change
        // how ImageIO applies unequal TIFF resolutions to a thumbnail.
        _ = try #require(CGImageSourceCopyPropertiesAtIndex(source, 0, nil))
        let image = try #require(CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: limit,
        ] as CFDictionary))
        // Keep the original bridge behavior in the independent reference.
        let result = NSMutableData()
        let destination = try #require(CGImageDestinationCreateWithData(result, "public.png" as CFString, 1, nil))
        CGImageDestinationAddImage(destination, image, nil)
        try #require(CGImageDestinationFinalize(destination))
        return result as Data
    }

    @Test func `accepted TIFF still returns exact transformed PNG`() throws {
        let image = try raster(width: 64, height: 48)
        let input = try encoded(image, type: "public.tiff", options: [
            kCGImagePropertyOrientation: 6,
            kCGImagePropertyTIFFDictionary: [kCGImagePropertyTIFFCompression: 1],
        ])
        let reference = try pngReference(input, limit: 64)
        try #require(reference.count <= 16 << 20)
        let pasted = try PasteImage(input)
        #expect(pasted.bytes == reference)
        #expect(pasted.suffix == "png")
        #expect(!pasted.resized)
        let source = try #require(CGImageSourceCreateWithData(pasted.bytes as CFData, nil))
        let png = try #require(CGImageSourceCreateImageAtIndex(source, 0, nil))
        #expect(png.width == 48)
        #expect(png.height == 64)
    }

    @Test func `oversized TIFF still returns exact fallback PNG`() throws {
        let image = try raster(width: 2300, height: 2300)
        let input = try encoded(image, type: "public.tiff", options: [
            kCGImagePropertyTIFFDictionary: [kCGImagePropertyTIFFCompression: 1],
        ])
        let full = try pngReference(input, limit: 2300)
        try #require(full.count > 16 << 20)
        let fallback = try pngReference(input, limit: 2048)
        try #require(fallback.count <= 16 << 20)
        let pasted = try PasteImage(input)
        #expect(pasted.bytes == fallback)
        #expect(pasted.suffix == "png")
        #expect(pasted.resized)
    }

    @Test func `exact 2048 TIFF still returns accepted PNG`() throws {
        let input = try encoded(raster(width: 2048, height: 2048), type: "public.tiff")
        let reference = try pngReference(input, limit: 2048)
        try #require(reference.count <= 16 << 20)
        let pasted = try PasteImage(input)
        #expect(pasted.bytes == reference)
        #expect(pasted.suffix == "png")
        #expect(!pasted.resized)
    }

    @Test func `incompressible 2048 images refuse oversized fallback`() throws {
        let image = try noisyRGBA16(width: 2048, height: 2048)
        for format in ["public.tiff", "public.png"] {
            let input = try encoded(image, type: format)
            // The input exceeds the direct passthrough cap; the exact
            // fallback is also too large, even at the 2048-pixel limit.
            try #require(input.count > 16 << 20, "\(format)")
            let reference = try pngReference(input, limit: 2048)
            try #require(reference.count > 16 << 20, "\(format)")
            #expect(throws: DaemonError.invalid("Choose a PNG, JPEG or GIF up to 16 MiB.")) {
                try PasteImage(input)
            }
        }
    }

    @Test func `smaller TIFF keeps exact full size settings and cap`() throws {
        /// Characterize both maximum-size settings with square, non-square,
        /// rotated and anisotropic sources. The accepted bytes still use the
        /// original full-size limit, and over-cap results refuse as before.
        func check(
            _ width: Int, _ height: Int, _ options: [CFString: Any],
            output: (Int, Int), oversized: Bool, halfWidth: Bool = false,
        ) throws {
            let image = try noisyRGBA16(width: width, height: height)
            let input = try encoded(image, type: "public.tiff", options: options)
            let full = try pngReference(input, limit: max(width, height))
            let fallback = try pngReference(input, limit: 2048)
            #expect(full == fallback)
            let source = try #require(CGImageSourceCreateWithData(full as CFData, nil))
            let properties = try #require(CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any])
            let actualWidth = try #require(properties[kCGImagePropertyPixelWidth] as? Int)
            let halved = halfWidth && actualWidth == output.0 / 2
            #expect(actualWidth == output.0 || halved)
            #expect(properties[kCGImagePropertyPixelHeight] as? Int == output.1)
            let exceedsCap = full.count > 16 << 20
            try #require(exceedsCap == (oversized && !halved))
            if exceedsCap {
                #expect(throws: DaemonError.invalid("Choose a PNG, JPEG or GIF up to 16 MiB.")) {
                    try PasteImage(input)
                }
            } else {
                let pasted = try PasteImage(input)
                #expect(pasted.bytes == full)
                #expect(!pasted.resized)
            }
        }
        try check(1600, 1600, [:], output: (1600, 1600), oversized: true)
        try check(1800, 1500, [kCGImagePropertyOrientation: 6], output: (1500, 1800), oversized: true)
        try check(2047, 1900, [kCGImagePropertyOrientation: 8], output: (1900, 2047), oversized: true)
        try check(1024, 1024, [:], output: (1024, 1024), oversized: false)
        // ImageIO can preserve or halve the width for this DPI ratio.
        // Pin the cap decision to the reference on this Mac.
        let unequalDPI: [CFString: Any] = [
            kCGImagePropertyOrientation: 8, kCGImagePropertyDPIWidth: 72, kCGImagePropertyDPIHeight: 144,
        ]
        try check(1600, 1600, unequalDPI, output: (1600, 1600), oversized: true, halfWidth: true)
        try check(1024, 1024, unequalDPI, output: (1024, 1024), oversized: false, halfWidth: true)
    }

    @Test func `resized TIFF refuses oversized fallback`() throws {
        let input = try encoded(noisyRGBA16(width: 2049, height: 2049), type: "public.tiff")
        try #require(pngReference(input, limit: 2049).count > 16 << 20)
        try #require(pngReference(input, limit: 2048).count > 16 << 20)
        #expect(throws: DaemonError.invalid("Choose a PNG, JPEG or GIF up to 16 MiB.")) {
            try PasteImage(input)
        }
    }

    @Test func `supported small formats keep original bytes`() throws {
        let image = try raster(width: 64, height: 48)
        for (type, suffix) in [("public.png", "png"), ("public.jpeg", "jpg"), ("com.compuserve.gif", "gif")] {
            let input = try encoded(image, type: type)
            let pasted = try PasteImage(input)
            #expect(pasted.bytes == input)
            #expect(pasted.suffix == suffix)
            #expect(!pasted.resized)
        }
    }
}
