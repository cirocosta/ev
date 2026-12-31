import Foundation

public enum GitHubImageAsset {
    private static let prefix = "https://github.com/user-attachments/assets/"

    private static let htmlTag =
        try? NSRegularExpression(pattern: #"\A<img((?:[ \t]+[a-z]+="[^"<>\r\n]*")+)[ \t]*/?>\z"#)
    private static let htmlAttribute = try? NSRegularExpression(pattern: #"([a-z]+)="([^"<>\r\n]*)""#)

    /// Convert only Markdown-classified HTML image tokens, never code or escaped text.
    public static func recognizingHTML(in text: AttributedString) -> AttributedString {
        var result = AttributedString()
        for run in text.runs {
            let piece = AttributedString(text[run.range])
            if run.inlinePresentationIntent?.contains(.inlineHTML) == true,
               let image = htmlImage(String(piece.characters))
            {
                result += image
            } else {
                result += piece
            }
        }
        return result
    }

    /// Preserve fence context even when the excerpt ends before its closing fence.
    public static func diffExcerpt(_ source: String) -> AttributedString {
        let excerpt = Excerpt.head(of: source, lines: 12, bytes: 1021) ?? source
        var result = AttributedString()
        var prose = ""
        var fence: MarkdownFence?
        let lines = excerpt.components(separatedBy: "\n")
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        func flush() {
            result +=
                recognizingHTML(in: (try? AttributedString(markdown: prose, options: options)) ??
                    AttributedString(prose))
            prose = ""
        }
        for (index, raw) in lines.enumerated() {
            let line = raw.hasSuffix("\r") ? String(raw.dropLast()) : raw
            let ending = index + 1 == lines.count ? "" : "\n"
            if let open = fence {
                result += AttributedString(raw + ending)
                if open.closes(with: line) {
                    fence = nil
                }
            } else if let open = MarkdownFence(line, offset: 0) {
                flush()
                result += AttributedString(raw + ending)
                fence = open
            } else {
                prose += raw + ending
            }
        }
        flush()
        return result
    }

    private static func htmlImage(_ tag: String) -> AttributedString? {
        guard tag.hasPrefix("<img"), tag.utf8.count <= 1024, let htmlTag, let htmlAttribute,
              let match = htmlTag.firstMatch(in: tag, range: NSRange(tag.startIndex..., in: tag)) else { return nil }
        var attrs: [String: String] = [:]
        for attr in htmlAttribute.matches(in: tag, range: match.range(at: 1)) {
            guard let keyRange = Range(attr.range(at: 1), in: tag),
                  let valueRange = Range(attr.range(at: 2), in: tag) else { return nil }
            let key = String(tag[keyRange]), value = String(tag[valueRange])
            guard attrs[key] == nil else { return nil }
            switch key {
            case "src", "alt": break
            case "width", "height":
                guard !value.isEmpty, value.utf8.allSatisfy({ (48 ... 57).contains($0) }) else { return nil }
            default: return nil
            }
            attrs[key] = value
        }
        guard let src = attrs["src"], let url = URL(string: src), url.absoluteString == src,
              id(for: url) != nil else { return nil }
        let alt = attrs["alt"] ?? ""
        var image = AttributedString(alt.isEmpty ? "\u{FFFC}" : alt)
        image.imageURL = url
        return image
    }

    public static func id(for url: URL) -> String? {
        let raw = url.absoluteString
        guard raw.hasPrefix(prefix) else { return nil }
        let id = raw.dropFirst(prefix.count)
        guard (1 ... 64).contains(id.utf8.count), id.utf8.first != 45,
              id.utf8
                  .allSatisfy({
                      (48 ... 57).contains($0) || (65 ... 90).contains($0) || (97 ... 122).contains($0) || $0 == 45 })
        else { return nil }
        return String(id)
    }
}

/// Ordered prose and image occurrences. Parsing belongs to Markdown preparation;
/// the renderer can use these parts without reparsing a source body.
public enum GitHubImagePart: Equatable, Sendable {
    case prose(AttributedString)
    case image(URL, label: String)

    /// Only the mounted level participates. Disclosure children are prepared separately.
    public static func visibleProse(in blocks: [GitHubMarkdownBlock]) -> [String] {
        blocks.flatMap { block -> [String] in
            guard case let .markdown(markdown) = block else { return [] }
            switch markdown {
            case let .heading(_, text), let .paragraph(text), let .quote(text): return [text]
            case let .list(items): return items.map(\.text)
            default: return []
            }
        }
    }

    public static func selectors(in parts: [Self]) -> [String] {
        var seen: Set<String> = []
        var selectors: [String] = []
        for case let .image(url, _) in parts {
            guard let id = GitHubImageAsset.id(for: url), seen.insert(id).inserted else { continue }
            selectors.append(id)
            if selectors.count == 4 {
                break
            }
        }
        return selectors
    }

    public static func split(_ text: AttributedString) -> [Self] {
        var parts: [Self] = []
        var prose = AttributedString()
        for run in text.runs {
            let piece = AttributedString(text[run.range])
            guard let url = run.imageURL else {
                prose += piece
                continue
            }
            if !prose.characters.isEmpty {
                parts.append(.prose(prose)); prose = AttributedString()
            }
            let label = String(piece.characters).replacingOccurrences(of: "\u{FFFC}", with: "")
            parts.append(.image(url, label: label))
        }
        if !prose.characters.isEmpty {
            parts.append(.prose(prose))
        }
        return parts
    }
}

public struct GitHubImageSource: Hashable, Sendable {
    public enum Kind: String, Encodable, Sendable {
        case description, comment, review, inline
    }

    public let kind: Kind
    public let id: Int?

    public init(_ kind: Kind, id: Int? = nil) {
        self.kind = kind
        self.id = id
    }
}

public struct GitHubImageProof: Codable, Hashable, Sendable {
    public static func currentRevision(_ projected: String?, id: Int, live: [Int: String]?) -> String? {
        guard let live else { return projected }
        return live[id] == projected ? projected : nil
    }

    public let revision: String
    public let generation: String

    public init(revision: String, generation: String) {
        self.revision = revision
        self.generation = generation
    }
}

public struct GitHubImageBatch: Decodable, Sendable {
    public struct Entry: Decodable, Sendable {
        public let id: String
        public let data: Data?
        public let retryAfter: UInt64?
    }

    public let revision: String?
    public let viewerLogin: String?
    public let generation: String?

    public func matches(_ proof: GitHubImageProof) -> Bool {
        revision == proof.revision && generation == proof.generation
    }

    public let images: [Entry]

    public static func retryDate(after seconds: UInt64, now: Date) -> Date? {
        // An unsupported Retry-After is represented by UInt64.max by the owner.
        guard seconds <= 86400 else { return nil }
        return now.addingTimeInterval(Double(seconds))
    }
}
