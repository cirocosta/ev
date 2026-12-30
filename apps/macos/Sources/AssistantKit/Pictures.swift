import CryptoKit
import EvKit
import Foundation
import ImageIO

private func digest(_ data: Data) -> String {
    SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
}

package enum ImageSource: Sendable {
    static let pasteLimit = 64 << 20

    case file(URL)
    case screenshot(Data)
}

private let blobLimit = 16 << 20

package extension Daemon {
    @concurrent func upload(_ url: URL, to target: Target) async throws -> Attachment {
        let scoped = url.startAccessingSecurityScopedResource()
        defer {
            if scoped {
                url.stopAccessingSecurityScopedResource()
            }
        }
        guard url.isFileURL, try url.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile == true else {
            throw DaemonError.invalid("Choose a regular image file.")
        }
        let file = try FileHandle(forReadingFrom: url)
        defer { try? file.close() }
        let bytes = try file.read(upToCount: blobLimit + 1) ?? Data()
        return try await upload(bytes, name: url.lastPathComponent, to: target)
    }

    @concurrent func screenshot(
        _ bytes: Data, number: Int, to target: Target,
    ) async throws -> (attachment: Attachment, resized: Bool) {
        let image = try PasteImage(bytes)
        let attachment = try await upload(image.bytes, name: "Screenshot \(number)." + image.suffix, to: target)
        return (attachment, image.resized)
    }

    private func upload(_ bytes: Data, name: String, to target: Target) async throws -> Attachment {
        guard !bytes.isEmpty, bytes.count <= blobLimit,
              let source = CGImageSourceCreateWithData(bytes as CFData, nil),
              let type = CGImageSourceGetType(source) as String?,
              ["public.png", "public.jpeg", "com.compuserve.gif"].contains(type)
        else { throw DaemonError.invalid("Choose a PNG, JPEG or GIF up to 16 MiB.") }
        try await verify(target.domain)
        let path = target.path + "/incarnations/\(target.incarnation)/blobs"
        var blob: Attachment = try await read(path, method: "POST", body: bytes)
        guard blob.ref == digest(bytes), blob.size == bytes.count, blob.width > 0, blob.height > 0 else {
            throw DaemonError.invalid("Could not verify the uploaded image.")
        }
        blob.name = name
        return blob
    }

    @concurrent func thumbnail(_ attachment: Attachment, in target: Target) async throws -> CGImage {
        let hash = attachment.ref
        guard hash.utf8.count == 64, hash.utf8.allSatisfy({ (48 ... 57).contains($0) || (97 ... 102).contains($0) })
        else { throw DaemonError.invalid("Missing image reference.") }
        try await verify(target.domain)
        let path = target.path + "/blobs/" + hash
        let data = try await http.request(path, method: "GET", body: Data(), consume: nil)
        guard digest(data) == hash, let source = CGImageSourceCreateWithData(data as CFData, nil),
              let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                  kCGImageSourceCreateThumbnailFromImageAlways: true,
                  kCGImageSourceCreateThumbnailWithTransform: true,
                  kCGImageSourceThumbnailMaxPixelSize: 640,
                  kCGImageSourceShouldCacheImmediately: true,
              ] as CFDictionary)
        else { throw DaemonError.invalid("Could not read the image.") }
        return image
    }
}

/// macOS can provide a screenshot as TIFF alone. Keep original PNG,
/// JPEG and GIF data when it fits. Bound decoded size during conversion.
struct PasteImage {
    let bytes: Data
    let suffix: String
    let resized: Bool

    init(_ data: Data) throws {
        guard data.count <= ImageSource.pasteLimit else { throw DaemonError.invalid("Paste an image up to 64 MiB.") }
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let type = CGImageSourceGetType(source) as String?,
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? Int,
              let height = properties[kCGImagePropertyPixelHeight] as? Int,
              width > 0, height > 0
        else { throw DaemonError.invalid("Could not read the pasted image.") }
        let edge = max(width, height)
        if data.count <= blobLimit, edge <= 8192,
           let ext = ["public.png": "png", "public.jpeg": "jpg", "com.compuserve.gif": "gif"][type]
        {
            bytes = data
            suffix = ext
            resized = false
            return
        }
        guard ["public.png", "public.jpeg", "public.tiff"].contains(type), edge <= 16384,
              width * height <= 8192 * 8192
        else { throw DaemonError.invalid("Try a smaller screenshot.") }
        suffix = "png"
        // Only a TIFF larger than the fallback has a distinct full-size
        // attempt. Keep the original full-size settings for smaller TIFFs.
        let fallback = 2048
        if type == "public.tiff", edge > fallback, edge <= 8192 {
            let png = try Self.encode(source, limit: edge)
            if png.length <= blobLimit {
                bytes = png as Data
                resized = false
                return
            }
        }
        let limit = type == "public.tiff" ? min(edge, fallback) : fallback
        let png = try Self.encode(source, limit: limit)
        guard png.length <= blobLimit else {
            throw DaemonError.invalid("Choose a PNG, JPEG or GIF up to 16 MiB.")
        }
        bytes = png as Data
        resized = edge > fallback
    }

    private static func encode(_ source: CGImageSource, limit: Int) throws -> NSMutableData {
        let png = NSMutableData()
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: limit,
        ] as CFDictionary),
            let output = CGImageDestinationCreateWithData(png, "public.png" as CFString, 1, nil)
        else { throw DaemonError.invalid("Could not convert the pasted image. Try a smaller screenshot.") }
        CGImageDestinationAddImage(output, image, nil)
        guard CGImageDestinationFinalize(output) else { throw DaemonError.invalid("Could not make a PNG.") }
        return png
    }
}
