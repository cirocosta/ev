import Foundation

/// The block structure of the Markdown a model writes: headings, lists,
/// quotes, fenced code, rules, and paragraphs. Inline styling is left to
/// the renderer.
public enum MarkdownBlock: Equatable, Sendable {
    case heading(Int, String)
    case paragraph(String)
    case list([ListItem])
    case quote(String)
    case code(language: String, text: String)
    case rule

    public struct ListItem: Equatable, Sendable {
        public var marker: String
        public var text: String
        public var depth: Int
    }

    /// The blocks of `source`, parsed once per text: a feed redraws a
    /// message far more often than the message changes.
    public static func cached(_ source: String) -> [MarkdownBlock] {
        let key = source as NSString
        if let hit = cache.object(forKey: key) {
            return hit.blocks
        }
        let blocks = parse(source)
        cache.setObject(Parsed(blocks), forKey: key, cost: source.utf8.count)
        return blocks
    }

    private final class Parsed {
        let blocks: [MarkdownBlock]
        init(_ blocks: [MarkdownBlock]) {
            self.blocks = blocks
        }
    }

    /// NSCache is thread-safe and evicts under memory pressure.
    private nonisolated(unsafe) static let cache: NSCache<NSString, Parsed> = {
        let cache = NSCache<NSString, Parsed>()
        cache.totalCostLimit = 8 << 20
        return cache
    }()

    /// The blocks of text that is still growing, as a streamed answer is:
    /// everything before its last blank line outside a fence is settled
    /// and parsed once, so each new token parses only the block it grows.
    public static func growing(_ source: String) -> [MarkdownBlock] {
        let utf8 = source.utf8
        var fenced = false
        var split: String.Index?
        var lineStart = utf8.startIndex
        while lineStart < utf8.endIndex {
            let lineEnd = utf8[lineStart...].firstIndex(of: UInt8(ascii: "\n")) ?? utf8.endIndex
            let line = source[lineStart ..< lineEnd].trimmingCharacters(in: .whitespaces)
            if line.hasPrefix("```") || line.hasPrefix("~~~") {
                fenced.toggle()
            } else if line.isEmpty, !fenced, lineEnd < utf8.endIndex {
                split = utf8.index(after: lineEnd)
            }
            lineStart = lineEnd < utf8.endIndex ? utf8.index(after: lineEnd) : utf8.endIndex
        }
        guard let split else { return parse(source) }
        return cached(String(source[..<split])) + parse(String(source[split...]))
    }

    public static func parse(_ source: String) -> [MarkdownBlock] {
        var parser = MarkdownParser()
        for line in source.components(separatedBy: "\n") {
            parser.feed(line)
        }
        return parser.finish()
    }
}

/// Reads Markdown a line at a time, holding the block being built.
struct MarkdownParser {
    private var blocks: [MarkdownBlock] = []
    private var paragraph: [String] = []
    private var items: [MarkdownBlock.ListItem] = []
    private var quote: [String] = []
    private var fence: Fence?

    private struct Fence {
        var language: String
        var lines: [String] = []
    }

    mutating func feed(_ raw: String) {
        let line = raw.trimmingCharacters(in: .whitespaces)
        if fence != nil {
            continueFence(raw, line)
        } else if line.hasPrefix("```") {
            flush()
            fence = Fence(language: String(line.dropFirst(3)).trimmingCharacters(in: .whitespaces))
        } else if line.isEmpty {
            flush()
        } else if ["---", "***", "___"].contains(line) {
            flush()
            blocks.append(.rule)
        } else if let heading = Self.heading(line) {
            flush()
            blocks.append(heading)
        } else {
            feedText(raw, line)
        }
    }

    /// A line of a quote, a list, or a paragraph.
    private mutating func feedText(_ raw: String, _ line: String) {
        if line.hasPrefix(">") {
            if !paragraph.isEmpty || !items.isEmpty {
                flush()
            }
            quote.append(String(line.dropFirst()).trimmingCharacters(in: .whitespaces))
        } else if let item = Self.listItem(raw, line) {
            if !paragraph.isEmpty || !quote.isEmpty {
                flush()
            }
            items.append(item)
        } else if !items.isEmpty, raw.hasPrefix("  ") {
            // a continuation line of the last list item.
            items[items.count - 1].text += " " + line
        } else {
            if !items.isEmpty || !quote.isEmpty {
                flush()
            }
            paragraph.append(raw)
        }
    }

    mutating func finish() -> [MarkdownBlock] {
        if let fence {
            blocks.append(.code(language: fence.language, text: fence.lines.joined(separator: "\n")))
            self.fence = nil
        }
        flush()
        return blocks
    }

    private mutating func continueFence(_ raw: String, _ line: String) {
        if line.hasPrefix("```"), let open = fence {
            blocks.append(.code(language: open.language, text: open.lines.joined(separator: "\n")))
            fence = nil
        } else {
            // in place: a copy of the fence would copy its lines each time.
            fence?.lines.append(raw)
        }
    }

    private mutating func flush() {
        if !paragraph.isEmpty {
            blocks.append(.paragraph(paragraph.joined(separator: "\n")))
        }
        if !items.isEmpty {
            blocks.append(.list(items))
        }
        if !quote.isEmpty {
            blocks.append(.quote(quote.joined(separator: "\n")))
        }
        paragraph = []
        items = []
        quote = []
    }

    private static func heading(_ line: String) -> MarkdownBlock? {
        let hashes = line.prefix { $0 == "#" }.count
        guard (1 ... 6).contains(hashes), line.dropFirst(hashes).first == " " else { return nil }
        return .heading(hashes, String(line.dropFirst(hashes + 1)))
    }

    private static func listItem(_ raw: String, _ line: String) -> MarkdownBlock.ListItem? {
        let depth = raw.prefix { $0 == " " }.count / 2
        if line.hasPrefix("- ") || line.hasPrefix("* ") || line.hasPrefix("+ ") {
            return .init(marker: "•", text: String(line.dropFirst(2)), depth: depth)
        }
        guard let dot = line.firstIndex(of: "."),
              !line[..<dot].isEmpty, line[..<dot].allSatisfy(\.isNumber),
              line[line.index(after: dot)...].hasPrefix(" ")
        else { return nil }
        return .init(marker: String(line[...dot]), text: String(line[line.index(dot, offsetBy: 2)...]), depth: depth)
    }
}
