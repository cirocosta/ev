import Foundation

public struct VisualPreviewLocator: Hashable, Sendable {
    public enum Size: String, Hashable, Sendable {
        case feed, detail

        var maxSide: Int {
            self == .feed ? 512 : 1024
        }
    }

    public enum Theme: String, Hashable, Sendable {
        case light, dark
    }

    public let session: String
    public let sequence: UInt64
    public let offset: Int
    public let size: Size
    public let theme: Theme

    public init(session: String, sequence: UInt64, offset: Int, size: Size, theme: Theme) {
        self.session = session
        self.sequence = sequence
        self.offset = offset
        self.size = size
        self.theme = theme
    }

    var query: [URLQueryItem] {
        [
            .init(name: "seq", value: String(sequence)),
            .init(name: "offset", value: String(offset)),
            .init(name: "size", value: size.rawValue),
            .init(name: "theme", value: theme.rawValue),
        ]
    }
}

/// Validates the wire format and dimensions before the caller decodes pixels.
public struct PreviewPNG: Sendable {
    public let data: Data
    public let width: Int
    public let height: Int

    init(_ data: Data, mime: String?, maxSide: Int, maxBytes: Int = 5 << 20) throws {
        let invalid = EvError(status: 0, code: "invalid_preview", message: "invalid visual preview PNG")
        guard mime == "image/png", (33 ... maxBytes).contains(data.count) else { throw invalid }
        let header = Array(data.prefix(24))
        let signature: [UInt8] = [137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82]
        guard header.starts(with: signature) else { throw invalid }
        width = header[16 ..< 20].reduce(0) { ($0 << 8) | Int($1) }
        height = header[20 ..< 24].reduce(0) { ($0 << 8) | Int($1) }
        guard (1 ... maxSide).contains(width), (1 ... maxSide).contains(height) else { throw invalid }
        self.data = data
    }
}
