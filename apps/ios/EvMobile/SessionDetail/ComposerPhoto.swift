import EvKit
import ImageIO
import UIKit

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
    @concurrent nonisolated static func prepare(_ data: Data, byteLimit: Int = Attachable.bytes) async throws -> Photo {
        let (bytes, mime) = try normalize(data, byteLimit: byteLimit)
        return Photo(bytes: bytes, mime: mime, preview: thumbnail(bytes))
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
    nonisolated static func normalize(_ data: Data, byteLimit: Int = Attachable.bytes) throws -> (Data, String) {
        let tooLarge = byteLimit == Attachable.bytes ? Attachable.tooLarge
            : "is too large to send: at most \(byteLimit >> 20) MB and 8192 pixels a side."
        switch Attachable.plan(for: data) {
        case let .original(mime) where data.count <= byteLimit: return (data, mime)
        case .original(mime: "image/gif"), .refuse: throw Unsendable(errorDescription: "This GIF \(tooLarge)")
        case .original, .shrink: break
        }
        // decode straight to at most 4096 pixels a side, well inside the
        // server's 8192 limit; drawing through UIKit would size in points
        // and triple a photo's pixels on a 3x screen.
        guard let cgImage = decoded(data, within: 4096) else {
            throw Unsendable(errorDescription: "This image could not be read as a PNG, JPEG, or GIF.")
        }
        guard let jpeg = UIImage(cgImage: cgImage).jpegData(compressionQuality: 0.85),
              jpeg.count <= byteLimit, Attachable.fits(jpeg)
        else {
            throw Unsendable(errorDescription: "This image \(tooLarge)")
        }
        return (jpeg, "image/jpeg")
    }
}

extension Composer {
    /// How many more images the draft can take: the server takes eight
    /// per message, counting those still on their way.
    var room: Int {
        Self.room(attached: attachments.count, pending: pending)
    }

    /// Pin the destination at the tap, before a task or picker can outlive the session.
    func captureIncarnation() -> String? {
        do {
            return try model.setupIncarnation()
        } catch {
            model.error = ErrorText(error)
            return nil
        }
    }

    /// Picked and pasted images, one queue: their places are held before
    /// anything is awaited, so a paste while a pick uploads, or two quick
    /// pastes, never take more than eight between them.
    func add(_ loads: [() async -> Data?], to incarnation: String) {
        let taken = min(loads.count, room)
        if taken < loads.count {
            model.error = "A message can have up to 8 images."
        }
        guard taken > 0 else { return }
        pending += taken
        Task { await upload(loads.prefix(taken), incarnation: incarnation) }
    }

    private func upload(_ loads: ArraySlice<() async -> Data?>, incarnation: String) async {
        for (i, load) in loads.enumerated() {
            defer { pending -= 1 }
            guard let data = await load() else {
                model.error = "This image could not be read."
                continue
            }
            let photo: Photo
            do {
                photo = try await Self.prepare(data)
            } catch {
                // one the server would refuse: nothing was uploaded for
                // it and no preview made. the rest still go.
                model.error = ErrorText(error)
                continue
            }
            if let attachment = await model.upload(
                photo.bytes, mime: photo.mime, name: "photo-\(i + 1)", expectedIncarnation: incarnation
            ), model.inputAvailable(incarnation) {
                previews[attachment.ref] = photo.preview
                attachments.append(attachment)
            }
        }
    }
}
