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

    public static func parse(_ source: String) -> [MarkdownBlock] {
        var parser = MarkdownParser()
        for line in source.components(separatedBy: "\n") {
            parser.feed(line)
        }
        return parser.finish()
    }
}

/// Parses text that grows, as a streamed answer does, without parsing
/// what is settled again: each call parses only the text after the last
/// point where the parser was at rest, a blank line outside a fence.
///
/// It has no grammar of its own. The settled prefix is found by the same
/// parser that parses the rest, so the two cannot disagree about what a
/// fence or a block is.
public struct GrowingMarkdown: Sendable {
    /// The blocks of the settled text, parsed once.
    private var settled: [MarkdownBlock] = []
    /// The settled text, as UTF-8: a prefix of every later source.
    private var prefix: [UInt8] = []

    public init() {}

    /// The blocks of `source`, and how many of them, from the start, are
    /// settled: later calls return those unchanged.
    public mutating func blocks(of source: String) -> (blocks: [MarkdownBlock], settled: Int) {
        let utf8 = Array(source.utf8)
        if !utf8.starts(with: prefix) {
            // not the text it grew from: start over.
            settled = []
            prefix = []
        }
        var parser = MarkdownParser()
        // where the parser was last at rest, and the blocks it had then.
        var rest: (offset: Int, blocks: Int)?
        var lineStart = prefix.count
        while lineStart <= utf8.count {
            let lineEnd = utf8[lineStart...].firstIndex(of: UInt8(ascii: "\n")) ?? utf8.count
            // a slice of valid UTF-8 between newlines is valid UTF-8.
            let line = String(bytes: utf8[lineStart ..< lineEnd], encoding: .utf8) ?? ""
            parser.feed(line)
            // a blank line that another line follows: what came before it
            // cannot change, unless a fence is open across it.
            if lineEnd < utf8.count, parser.isAtRest, line.allSatisfy({ $0 == " " || $0 == "\t" }) {
                rest = (lineEnd + 1, parser.finishedBlocks)
            }
            lineStart = lineEnd + 1
        }
        let tail = parser.finish()
        if let rest {
            settled += tail[..<rest.blocks]
            prefix = Array(utf8[..<rest.offset])
            return (settled + tail[rest.blocks...], settled.count)
        }
        return (settled + tail, settled.count)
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

    /// Nothing is being built: no open fence, paragraph, list or quote.
    var isAtRest: Bool {
        fence == nil && paragraph.isEmpty && items.isEmpty && quote.isEmpty
    }

    /// The blocks finished so far.
    var finishedBlocks: Int {
        blocks.count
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
