import CryptoKit
import EvKit
import Foundation
import ImageIO

private func digest(_ data: Data) -> String {
    SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
}

package extension Daemon {
    @concurrent func upload(_ url: URL, to target: Target) async throws -> Attachment {
        let scoped = url.startAccessingSecurityScopedResource()
        defer {
            if scoped {
                url.stopAccessingSecurityScopedResource()
            }
        }
        let limit = 16 << 20
        guard url.isFileURL, try url.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile == true else {
            throw DaemonError.invalid("Choose a regular image file.")
        }
        let file = try FileHandle(forReadingFrom: url)
        defer { try? file.close() }
        guard let bytes = try file.read(upToCount: limit + 1), !bytes.isEmpty, bytes.count <= limit,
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
        blob.name = url.lastPathComponent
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
