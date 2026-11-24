import EvKit
import ImageIO
import UIKit
import UniformTypeIdentifiers

/// A picked or pasted photo, made ready to upload.
extension Composer {
    /// A photo ready to upload: its bytes, their type, and a preview.
    struct Photo {
        var bytes: Data
        var mime: String
        var preview: UIImage?
    }

    /// Why a picked image is not sent, in words for the person.
    struct Unsendable: LocalizedError {
        var errorDescription: String?
    }

    /// Decoding and encoding a photo takes hundreds of milliseconds, so
    /// it runs off the main actor, where it would freeze the keyboard and
    /// the stream. An image the server would refuse throws here, before
    /// a preview is made of it.
    @concurrent nonisolated static func prepare(_ data: Data) async throws -> Photo {
        let (bytes, mime) = try normalize(data)
        return Photo(bytes: bytes, mime: mime, preview: thumbnail(bytes))
    }

    /// A pasted image's bytes, in the first image type it offers; nil
    /// when it offers none or cannot be read.
    static func load(_ provider: NSItemProvider) async -> Data? {
        guard let type = provider.registeredContentTypes.first(where: { $0.conforms(to: .image) }) else {
            return nil
        }
        return await withCheckedContinuation { done in
            _ = provider.loadDataRepresentation(for: type) { data, _ in done.resume(returning: data) }
        }
    }

    /// A preview at most 156 pixels a side, decoded at that size rather
    /// than decoding the whole image and shrinking it.
    nonisolated static func thumbnail(_ data: Data) -> UIImage? {
        decoded(data, within: 156).map(UIImage.init(cgImage:))
    }

    /// The image decoded straight to at most `size` pixels a side, the
    /// right way up.
    private nonisolated static func decoded(_ data: Data, within size: Int) -> CGImage? {
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: size,
        ]
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }

    /// The server takes PNG, JPEG, or GIF, up to a size; photos are often
    /// HEIC. One it takes goes byte for byte. A still image it would not
    /// take, for its format or its size, is decoded smaller and encoded
    /// as a JPEG, and checked again. A GIF too large is refused: made
    /// smaller it would stop moving.
    nonisolated static func normalize(_ data: Data) throws -> (Data, String) {
        switch Attachable.plan(for: data) {
        case let .original(mime): return (data, mime)
        case let .refuse(reason): throw Unsendable(errorDescription: reason)
        case .shrink: break
        }
        // decode straight to at most 4096 pixels a side, well inside the
        // server's 8192 limit; drawing through UIKit would size in points
        // and triple a photo's pixels on a 3x screen.
        guard let cgImage = decoded(data, within: 4096) else {
            throw Unsendable(errorDescription: "This image could not be read as a PNG, JPEG, or GIF.")
        }
        guard let jpeg = UIImage(cgImage: cgImage).jpegData(compressionQuality: 0.85), Attachable.fits(jpeg) else {
            throw Unsendable(errorDescription: "This image \(Attachable.tooLarge)")
        }
        return (jpeg, "image/jpeg")
    }
}
