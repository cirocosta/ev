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
    /// A closed visual fence; `offset` is its opening marker's UTF-8 offset.
    case visual(language: String, text: String, offset: Int)
    case rule
    /// A table: the cells of its header and of each row, as inline text.
    /// A row has at most the header's cells, and fewer when it was written
    /// with fewer: the cells it lacks are blank.
    /// `first` is false for a later part of a table shown in parts, which
    /// has the header to name its cells by and does not show it again.
    /// `plan` is how the whole table is laid out, decided once where it is
    /// parsed: a part keeps the whole's, so that every part is laid out as
    /// one table.
    case table(header: [String], rows: [[String]], first: Bool, plan: TablePlan)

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
        var offset = 0
        for line in source.components(separatedBy: "\n") {
            parser.feed(line, at: offset)
            offset += line.utf8.count + 1
        }
        return parser.finish()
    }
}

/// Parses text that grows, as a streamed answer does, without parsing
/// what it parsed before: each line is fed to the parser once, when it is
/// whole, and only the line still being written is parsed with each call.
/// What came before a blank line outside a fence is settled: its blocks
/// no longer change.
///
/// It has no grammar of its own. The settled prefix is found by the same
/// parser that parses the rest, so the two cannot disagree about what a
/// fence or a block is.
public struct GrowingMarkdown: Sendable {
    /// The blocks of the settled text, parsed once.
    private var settled: [MarkdownBlock] = []
    /// The parser of what followed the settled text, fed its whole lines:
    /// a fence that stays open is never settled, and parsing its lines
    /// again with every token made a long one cost the square of its
    /// length.
    private var parser = MarkdownParser()
    /// The last source, the stream it is of, and how many of its bytes,
    /// all whole lines, were fed: a later source that starts with them
    /// goes on from there.
    private var source = ""
    private var stream: Int?
    private var fed = 0
    /// How much of an open fence a reader shows (see `init`).
    private let shown: Int
    /// How many lines were fed to the parser, over all calls.
    private(set) var parsed = 0
    /// Bytes of text fed before a call that the call compared or copied,
    /// over all calls.
    private(set) var walked = 0

    /// `shown` is how much of an open fence's code a reader shows. Past
    /// it, the line still being written is left out of the fence, where
    /// nobody would see it, rather than copy all the code to add it.
    public init(shown: Int = .max) {
        self.shown = shown
    }

    /// The blocks of `source`, and how many of them, from the start, are
    /// settled: later calls return those unchanged. `stream` numbers a
    /// text that only grows: while it is the same, the text fed before is
    /// not compared again. Under a new number, or none, it is, and a text
    /// that does not start with it is parsed anew.
    public mutating func blocks(of source: String, stream: Int? = nil) -> (blocks: [MarkdownBlock], settled: Int) {
        let grows = stream != nil && stream == self.stream && source.utf8.count >= fed
        if !grows {
            walked += fed
            if !Self.agree(source, self.source, first: fed) {
                // not the text it grew from: start over.
                (settled, parser, fed) = ([], MarkdownParser(), 0)
            }
        }
        (self.source, self.stream) = (source, stream)
        var source = source
        return source.withUTF8 { utf8 in
            while let end = utf8[fed...].firstIndex(of: UInt8(ascii: "\n")) {
                let line = Self.line(utf8[fed ..< end])
                parser.feed(line, at: fed)
                parsed += 1
                fed = end + 1
                // a blank line that another line follows: what came before
                // it cannot change, unless a fence is open across it. a
                // parser at rest is a new one but for its blocks.
                if parser.isAtRest, line.allSatisfy({ $0 == " " || $0 == "\t" }) {
                    settled += parser.finish()
                    parser = MarkdownParser()
                }
            }
            // the line still being written, on a copy: the next call will
            // have more of it.
            var rest = parser
            // adding to the fence's code copies it: the parser holds it too.
            walked += parser.fenceBytes < shown ? parser.fenceBytes : 0
            rest.feed(Self.line(utf8[fed...]), at: fed, shown: shown)
            parsed += 1
            return (settled + rest.finish(), settled.count)
        }
    }

    /// Whether `a` and `b` both have at least `count` bytes, and the same
    /// first `count`.
    private static func agree(_ a: String, _ b: String, first count: Int) -> Bool {
        guard a.utf8.count >= count, b.utf8.count >= count else { return false }
        guard count > 0 else { return true }
        var (a, b) = (a, b)
        return a.withUTF8 { a in
            b.withUTF8 { b in memcmp(a.baseAddress, b.baseAddress, count) == 0 }
        }
    }

    /// A slice of valid UTF-8 between newlines, which is valid UTF-8.
    private static func line(_ bytes: Slice<UnsafeBufferPointer<UInt8>>) -> String {
        String(bytes: bytes, encoding: .utf8) ?? ""
    }
}

/// How a table is laid out on a screen the width of a hand, decided once
/// for the whole table from its columns' longest cells. A long table is
/// shown in parts, and each part deciding for itself made one table
/// change its form, and its columns their places, from part to part.
public struct TablePlan: Equatable, Sendable {
    /// The columns that still make a grid, and the characters of a cell.
    public static let gridColumns = 3
    public static let gridCell = 24

    /// Whether the table reads as a grid: a few columns of short cells.
    /// Any other is shown row by row, each row a record.
    public let isGrid: Bool
    /// The share of a grid's width each column takes, the same in every
    /// part: by its longest cell, with room for a short one's widest
    /// letters. Records have no columns to share out, and no weights.
    public let weights: [Int]

    /// The plan of a table with this header and these rows, each row no
    /// wider than the header.
    public init(header: [String], rows: [[String]]) {
        self = Self.measured(header: header, rows: rows).plan
    }

    /// The plan of a table whose columns' longest cells are `widths`
    /// characters long.
    init(widths: [Int]) {
        isGrid = widths.count <= Self.gridColumns && widths.allSatisfy { $0 <= Self.gridCell }
        weights = isGrid ? widths.map { max(4, $0 + 2) } : []
    }

    /// The plan, and how many cells were weighed for it. A header of more
    /// columns than a grid has decides alone, and the first cell longer
    /// than a grid's ends the weighing: a wide or long table is records,
    /// and its cells' lengths would go unused.
    static func measured(header: [String], rows: [[String]]) -> (plan: TablePlan, weighed: Int) {
        let records = TablePlan(widths: Array(repeating: 0, count: gridColumns + 1))
        guard header.count <= gridColumns else { return (records, 0) }
        var widths = Array(repeating: 0, count: header.count)
        var weighed = 0
        // whether every cell of `row` fits a grid's.
        func fits(_ row: [String]) -> Bool {
            for (i, cell) in row.prefix(header.count).enumerated() {
                weighed += 1
                // counted no further than a grid's cell is long.
                let width = cell.prefix(gridCell + 1).count
                if width > gridCell {
                    return false
                }
                widths[i] = max(widths[i], width)
            }
            return true
        }
        guard fits(header), rows.allSatisfy(fits) else { return (records, weighed) }
        return (TablePlan(widths: widths), weighed)
    }

    /// The width of each column of a grid `width` wide, `spacing` between
    /// two columns: a matter of the plan and the width alone, so that two
    /// parts of a table as wide as each other agree on it.
    public func columns(in width: Double, spacing: Double) -> [Double] {
        let total = weights.reduce(0, +)
        guard total > 0 else { return [] }
        let room = max(0, width - spacing * Double(weights.count - 1))
        return weights.map { room * Double($0) / Double(total) }
    }
}

/// Reads Markdown a line at a time, holding the block being built.
struct MarkdownParser {
    private var blocks: [MarkdownBlock] = []
    private var paragraph: [String] = []
    private var items: [MarkdownBlock.ListItem] = []
    private var quote: [String] = []
    /// Lines that start with a pipe: a table, if the second rules it.
    private var table: [String] = []
    private var fence: Fence?

    private struct Fence {
        let language: String
        let marker: Character
        let width: Int
        let offset: Int
        /// Its lines so far, joined as they come: an open fence's block is
        /// made again with each token, and joining them each time cost the
        /// length of the code.
        var text: String?

        init?(_ line: Substring, offset: Int) {
            guard let marker = line.first, marker == "`" || marker == "~" else { return nil }
            let width = line.prefix(while: { $0 == marker }).count
            guard width >= 3 else { return nil }
            let info = line.dropFirst(width)
            guard marker != "`" || !info.contains("`") else { return nil }
            language = info.split(whereSeparator: \.isWhitespace).first.map(String.init) ?? ""
            self.marker = marker
            self.width = width
            self.offset = offset
        }

        func closes(with line: String) -> Bool {
            line.count >= width && line.allSatisfy { $0 == marker }
        }

        mutating func append(_ line: String) {
            if text == nil {
                text = line
            } else {
                text?.append("\n")
                text?.append(line)
            }
        }

        func block(closed: Bool) -> MarkdownBlock {
            let text = text ?? ""
            let format = language.lowercased()
            if closed, format == "mermaid" || format == "svg" {
                return .visual(language: format, text: text, offset: offset)
            }
            return .code(language: language, text: text)
        }
    }

    /// How long the open fence's code is so far, in UTF-8 bytes.
    var fenceBytes: Int {
        fence?.text?.utf8.count ?? 0
    }

    /// Nothing is being built: no open fence, paragraph, list or quote.
    var isAtRest: Bool {
        fence == nil && paragraph.isEmpty && items.isEmpty && quote.isEmpty && table.isEmpty
    }

    /// Reads the line `raw`, which starts at UTF-8 offset `offset`. A
    /// line of an open fence whose code is `shown` bytes or more long is
    /// not added to it, unless it closes it.
    mutating func feed(_ raw: String, at offset: Int, shown: Int = .max) {
        let raw = raw.hasSuffix("\r") ? String(raw.dropLast()) : raw
        let line = raw.trimmingCharacters(in: .whitespaces)
        let indent = raw.utf8.prefix(while: { $0 == 32 }).count
        if fence != nil {
            continueFence(raw, line, indent: indent, adds: fenceBytes < shown)
        } else if indent <= 3, let open = Fence(raw.dropFirst(indent), offset: offset + indent) {
            flush()
            fence = open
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
        if line.hasPrefix("|") {
            if !paragraph.isEmpty || !items.isEmpty || !quote.isEmpty {
                flush()
            }
            table.append(line)
            return
        }
        if !table.isEmpty {
            flush()
        }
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
            blocks.append(fence.block(closed: false))
            self.fence = nil
        }
        flush()
        return blocks
    }

    private mutating func continueFence(_ raw: String, _ line: String, indent: Int, adds: Bool) {
        if raw.utf8.dropFirst(indent).first != 9, indent <= 3, let open = fence, open.closes(with: line) {
            blocks.append(open.block(closed: true))
            fence = nil
        } else if adds {
            // in place: a copy of the fence would copy its text each time.
            fence?.append(raw)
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
        if !table.isEmpty {
            blocks.append(Self.table(table))
        }
        paragraph = []
        items = []
        quote = []
        table = []
    }

    /// Lines of pipes as a table, when the second is the rule under a
    /// header (`| --- | :-: |`); as the paragraph they are otherwise, which
    /// is also what a table still being written is until its rule arrives.
    private static func table(_ lines: [String]) -> MarkdownBlock {
        let rows = lines.map(cells)
        guard rows.count >= 2, !rows[1].isEmpty,
              rows[1].allSatisfy({ cell in
                  cell.contains("-") && cell.allSatisfy { "-: ".contains($0) }
              })
        else { return .paragraph(lines.joined(separator: "\n")) }
        let header = rows[0]
        // no row wider than the header: long ones are cut. a short one
        // stays short, its missing cells blank to whoever draws it; padded,
        // a wide table of short rows held rows times columns of nothing.
        let body = rows.dropFirst(2).map { Array($0.prefix(header.count)) }
        // planned here, once for a text: the feed's rows are made again
        // far more often than a table changes.
        return .table(header: header, rows: body, first: true, plan: TablePlan(header: header, rows: body))
    }

    /// The cells of one line of a table: between its pipes, a pipe that
    /// is escaped (`\|`) or inside `code` being part of a cell.
    ///
    /// The table takes the pipe's escape and no other. Every other
    /// backslash is the inline text's, and reaches it as written: a path
    /// or a pattern in code keeps its backslashes, and `\*` stays an
    /// escaped asterisk for whoever styles the cell.
    static func cells(_ line: String) -> [String] {
        measuredCells(line).cells
    }

    /// The cells of a line, and how many of its characters were looked at.
    static func measuredCells(_ line: String) -> (cells: [String], examined: Int) {
        let chars = Array(line)
        var out: [String] = []
        var cell = ""
        var i = 0
        var runs = Runs()
        while i < chars.count {
            runs.examined += 1
            let c = chars[i]
            if c == "\\", i + 1 < chars.count {
                // an escape is a pair, so that of two backslashes before a
                // pipe neither is the pipe's.
                if chars[i + 1] != "|" {
                    cell.append(c)
                }
                cell.append(chars[i + 1])
                i += 2
            } else if c == "`" {
                i = code(chars, at: i, into: &cell, runs: &runs)
            } else if c == "|" {
                out.append(cell.trimmingCharacters(in: .whitespaces))
                cell = ""
                i += 1
            } else {
                cell.append(c)
                i += 1
            }
        }
        out.append(cell.trimmingCharacters(in: .whitespaces))
        // the pipes at the line's ends bound it; they make no cells.
        if out.first == "" {
            out.removeFirst()
        }
        if out.last == "" {
            out.removeLast()
        }
        return (out, runs.examined)
    }

    /// The runs of backticks a row's searches for a closing run have
    /// passed, as CommonMark's reference parser keeps them: once one
    /// search reached the end of the row, a run of a width not seen after
    /// an opener has nothing to close it, and is not looked for again.
    /// Unclosed runs of different widths otherwise each read the rest of
    /// the row.
    private struct Runs {
        /// Where the last run of each width starts.
        var last: [Int: Int] = [:]
        /// A search went on to the end of the row: every run after where
        /// it started is in `last`.
        var ended = false
        var examined = 0
    }

    /// Adds to `cell` what the run of backticks at `start` opens, and
    /// returns where the line goes on. An equal run closes it, as inline
    /// Markdown has it, and what is between is code: its pipes are the
    /// cell's, and a backslash in it is a character, except the one that
    /// escapes a pipe. A run that nothing closes is its own characters.
    private static func code(_ chars: [Character], at start: Int, into cell: inout String, runs: inout Runs) -> Int {
        var open = start
        while open < chars.count, chars[open] == "`" {
            open += 1
        }
        let width = open - start
        var close: Int?
        // searches go left to right, so a run of this width after the one
        // that ended is after this opener too, or there is none.
        if !runs.ended || runs.last[width, default: -1] >= open {
            var run = 0
            for j in open ... chars.count {
                runs.examined += 1
                if j < chars.count, chars[j] == "`" {
                    run += 1
                    continue
                }
                if run > 0 {
                    // a later search passes runs an earlier one passed.
                    runs.last[run] = max(runs.last[run, default: -1], j - run)
                }
                if run == width {
                    close = j
                    break
                }
                run = 0
            }
            runs.ended = runs.ended || close == nil
        }
        guard let close else {
            cell.append(contentsOf: chars[start ..< open])
            return open
        }
        for j in start ..< close where !(chars[j] == "\\" && chars[j + 1] == "|") {
            cell.append(chars[j])
        }
        return close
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
