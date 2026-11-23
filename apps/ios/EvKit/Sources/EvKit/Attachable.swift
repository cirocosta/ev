import Foundation

/// What the server takes as an image attachment, checked here before any
/// work is done for one it would refuse: a PNG, JPEG or GIF of at most
/// 16 MiB and 8192 pixels a side (crates/ev-session/src/blobs.rs).
public enum Attachable {
    /// The most bytes of an encoded image.
    public static let bytes = 16 << 20
    /// The most pixels of a side.
    public static let side = 8192

    public enum Format: String, Sendable {
        case png = "image/png"
        case jpeg = "image/jpeg"
        case gif = "image/gif"
    }

    /// What to do with a picked image.
    public enum Plan: Equatable, Sendable {
        /// Send its bytes as they are.
        case original(mime: String)
        /// A still image the server would not take as it is: decode it
        /// smaller and encode it as a JPEG.
        case shrink
        /// Nothing can be sent of it: why, for the person.
        case refuse(String)
    }

    /// One sentence for an image that cannot be sent.
    public static let tooLarge = "is too large to send: at most 16 MB and 8192 pixels a side."

    /// The plan for a picked image, from its size and its header alone.
    public static func plan(for data: Data) -> Plan {
        guard let format = format(of: data) else { return .shrink }
        if fits(data) {
            return .original(mime: format.rawValue)
        }
        // made smaller, a GIF would stop moving: it is refused instead.
        return format == .gif ? .refuse("This GIF \(tooLarge)") : .shrink
    }

    /// Whether the server's limits allow these encoded bytes. An image
    /// whose size cannot be read here is left for the server to judge, as
    /// is one that says it has no pixels.
    public static func fits(_ data: Data) -> Bool {
        guard data.count <= bytes else { return false }
        guard let size = size(of: data) else { return true }
        return size.width <= side && size.height <= side
    }

    /// The format the bytes start as, of those the server takes.
    public static func format(of data: Data) -> Format? {
        if data.starts(with: [0x89, 0x50, 0x4E, 0x47]) {
            return .png
        }
        if data.starts(with: [0xFF, 0xD8]) {
            return .jpeg
        }
        if data.starts(with: [0x47, 0x49, 0x46]) {
            return .gif
        }
        return nil
    }

    /// The pixels the image's header says it has; nil when the bytes are
    /// not such an image or end before saying.
    public static func size(of data: Data) -> (width: Int, height: Int)? {
        guard let format = format(of: data) else { return nil }
        return data.withUnsafeBytes { raw -> (width: Int, height: Int)? in
            let bytes = raw.bindMemory(to: UInt8.self)
            func be16(_ i: Int) -> Int {
                Int(bytes[i]) << 8 | Int(bytes[i + 1])
            }
            switch format {
            case .png:
                // the signature, then the first chunk, which is the header.
                guard bytes.count >= 24 else { return nil }
                return (be16(16) << 16 | be16(18), be16(20) << 16 | be16(22))
            case .gif:
                guard bytes.count >= 10 else { return nil }
                return (Int(bytes[6]) | Int(bytes[7]) << 8, Int(bytes[8]) | Int(bytes[9]) << 8)
            case .jpeg:
                return frame(bytes)
            }
        }
    }

    /// The size in a JPEG's frame header, found by walking its segments:
    /// a camera's file has its EXIF, and a preview, before it.
    private static func frame(_ bytes: UnsafeBufferPointer<UInt8>) -> (width: Int, height: Int)? {
        var i = 2
        while i + 3 < bytes.count {
            guard bytes[i] == 0xFF else { return nil }
            let marker = bytes[i + 1]
            // a fill byte before a marker.
            if marker == 0xFF {
                i += 1
                continue
            }
            // markers that stand alone.
            if marker == 0x01 || (0xD0 ... 0xD8).contains(marker) {
                i += 2
                continue
            }
            let length = Int(bytes[i + 2]) << 8 | Int(bytes[i + 3])
            // a start of frame, not the tables that share its range; the
            // scan and the end come after any frame.
            if (0xC0 ... 0xCF).contains(marker), ![0xC4, 0xC8, 0xCC].contains(marker) {
                guard i + 8 < bytes.count else { return nil }
                let height = Int(bytes[i + 5]) << 8 | Int(bytes[i + 6])
                let width = Int(bytes[i + 7]) << 8 | Int(bytes[i + 8])
                return (width, height)
            }
            guard marker != 0xD9, marker != 0xDA, length >= 2 else { return nil }
            i += 2 + length
        }
        return nil
    }
}
