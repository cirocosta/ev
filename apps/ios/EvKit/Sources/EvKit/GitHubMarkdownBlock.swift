import Foundation

/// GitHub renders these HTML containers around ordinary Markdown. Keep
/// their children as source until a reader opens them.
public enum GitHubMarkdownBlock: Equatable, Sendable {
    case markdown(MarkdownBlock)
    case disclosure(summary: String?, source: String, initiallyExpanded: Bool)

    public static func cached(_ source: String) -> [Self] {
        let key = source as NSString
        if let hit = cache.object(forKey: key) {
            return hit.blocks
        }
        let blocks = parse(source)
        cache.setObject(Parsed(blocks: blocks), forKey: key, cost: source.utf8.count)
        return blocks
    }

    private final class Parsed {
        let blocks: [GitHubMarkdownBlock]
        init(blocks: [GitHubMarkdownBlock]) {
            self.blocks = blocks
        }
    }

    /// NSCache is thread-safe. The cache holds no disclosure state.
    private nonisolated(unsafe) static let cache: NSCache<NSString, Parsed> = {
        let cache = NSCache<NSString, Parsed>()
        cache.totalCostLimit = 4 << 20
        cache.countLimit = 512
        return cache
    }()

    static func parse(_ source: String) -> [Self] {
        guard source.range(of: "<details", options: .caseInsensitive) != nil else {
            return MarkdownBlock.cached(source).map(markdown)
        }
        let lines = source.components(separatedBy: "\n")
        var blocks: [Self] = []
        var scanner = Scanner()
        var start = 0
        var startOffset = 0

        for (index, line) in lines.enumerated() {
            if let group = scanner.read(line, at: index) {
                blocks += MarkdownBlock.parse(lines: lines[start ..< group.line], at: startOffset).map(Self.markdown)
                blocks.append(disclosure(lines[(group.line + 1) ..< index], group: group))
                start = index + 1
                startOffset = scanner.offset
            }
        }

        guard !blocks.isEmpty else { return MarkdownBlock.cached(source).map(Self.markdown) }
        blocks += MarkdownBlock.parse(lines: lines[start...], at: startOffset).map(Self.markdown)
        return blocks
    }

    private static func disclosure(_ lines: ArraySlice<String>, group: Scanner.Group) -> Self {
        if let label = group.summary {
            return .disclosure(
                summary: label.isEmpty ? nil : label,
                source: lines.joined(separator: "\n"),
                initiallyExpanded: group.expanded
            )
        }
        let first = lines.firstIndex { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        if let first, let label = summary(lines[first]) {
            return .disclosure(
                summary: label.isEmpty ? nil : label,
                source: lines[(first + 1)...].joined(separator: "\n"),
                initiallyExpanded: group.expanded
            )
        }
        return .disclosure(summary: nil, source: lines.joined(separator: "\n"), initiallyExpanded: group.expanded)
    }

    private static func summary(_ raw: String) -> String? {
        let line = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        let open = "<summary>"
        let close = "</summary>"
        guard line.lowercased().hasPrefix(open), line.lowercased().hasSuffix(close) else { return nil }
        return line.dropFirst(open.count).dropLast(close.count).trimmingCharacters(in: .whitespaces)
    }

    private struct Scanner {
        struct Group {
            let line: Int
            let expanded: Bool
            let summary: String?
        }

        private var fence: MarkdownFence?
        private var inComment = false
        private var pending: Group?
        private var depth = 0
        private var supported = true
        private(set) var offset = 0

        mutating func read(_ raw: String, at index: Int) -> Group? {
            let start = offset
            offset += raw.utf8.count + 1
            let line = raw.hasSuffix("\r") ? String(raw.dropLast()) : raw
            if let open = fence {
                if open.closes(with: line) {
                    fence = nil
                }
                return nil
            }
            if inComment {
                inComment = !line.contains("-->")
                return nil
            }
            if let open = MarkdownFence(line, offset: start) {
                fence = open
                return nil
            }

            // Tags in indented code and text are ordinary Markdown.
            let indent = line.utf8.prefix(while: { $0 == 32 }).count
            guard indent <= 3, line.dropFirst(indent).first == "<" else { return nil }
            let tag = line.trimmingCharacters(in: .whitespaces)
            if tag.hasPrefix("<!--") {
                inComment = !tag.contains("-->")
            } else if let open = Self.opener(tag) {
                if depth == 0 {
                    pending = Group(line: index, expanded: open.kind == .expanded, summary: open.summary)
                    supported = true
                }
                depth += 1
                // Bound automatically opened nested sections on first layout.
                supported = supported && open.kind != .unsupported && depth <= 8
            } else if tag.lowercased() == "</details>", depth > 0 {
                depth -= 1
                if depth == 0 {
                    defer { pending = nil }
                    return supported ? pending : nil
                }
            }
            return nil
        }

        private enum Opening { case collapsed, expanded, unsupported }

        private static func opener(_ raw: String) -> (kind: Opening, summary: String?)? {
            let tag = raw.dropFirst()
            let name = tag.prefix { !$0.isWhitespace && $0 != ">" }
            guard name.lowercased() == "details", let end = endOfTag(tag) else { return nil }
            let rest = tag[tag.index(after: end)...].trimmingCharacters(in: .whitespaces)
            let label = rest.isEmpty ? nil : summary(rest)
            guard rest.isEmpty || label != nil else { return nil }
            let attributes = tag[name.endIndex ..< end].lowercased().split(whereSeparator: \.isWhitespace)
            switch attributes {
            case []: return (.collapsed, label)
            case ["open"]: return (.expanded, label)
            default: return (.unsupported, label)
            }
        }

        private static func endOfTag(_ tag: Substring) -> String.Index? {
            var quote: Character?
            for index in tag.indices {
                let character = tag[index]
                if let active = quote {
                    if character == active {
                        quote = nil
                    }
                } else if character == "\"" || character == "'" {
                    quote = character
                } else if character == "<" {
                    return nil
                } else if character == ">" {
                    return index
                }
            }
            return nil
        }
    }
}
