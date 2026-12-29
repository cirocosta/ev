import Darwin
import Foundation

/// The table never parses a patch or splits the whole file while scrolling.
/// A nil after-line is a removed line or a hunk heading, never a source citation.
package final class SourceLines: Sendable {
    package struct Mark: Sendable, Equatable {
        package let before: Int?
        package let after: Int?
        package var prefix: String {
            switch (before, after) {
            case (nil, nil): ""
            case (nil, _): "+"
            case (_, nil): "−"
            default: ""
            }
        }
    }

    package let text: SourceText
    package let marks: [Mark]
    private let widths: [UInt16]
    package let memoryCost: Int
    package let widest: Int
    package let notice: String?
    package let version: String?
    package let numbers: Int
    package let styles: [Int: [SourceStyle]]
    package static let displayLimit = 8192

    package func number(_ row: Int) -> Int? {
        guard text.indices.contains(row) else { return nil }
        return marks.isEmpty ? row + 1 : marks[row].after
    }

    package func row(_ number: Int) -> Int? {
        if marks.isEmpty {
            return number > 0 && number <= text.count ? number - 1 : nil
        }
        return marks.firstIndex { $0.after == number }
    }

    /// Only contiguous working lines in one hunk form a citation.
    /// Removed lines may separate two adjacent lines in the working file.
    package func selection(_ rows: IndexSet) -> ClosedRange<Int>? {
        guard let first = rows.first, let last = rows.last, rows.count == last - first + 1,
              let low = number(first), let high = number(last), low > 0, low <= high else { return nil }
        if !marks.isEmpty, marks[first ... last].contains(where: { $0.after == nil && $0.before == nil }) {
            return nil
        }
        return low ... high
    }

    /// UTF-16 break positions for the attributed string. Size and draw from
    /// the same breaks so the last fragment can never land under the next row.
    package func wraps(_ row: Int, columns: Int) -> [Int] {
        guard columns > 0, Int(widths[row]) > columns else { return [] }
        var line = text.display(row)
        let width = max(8, columns)
        if line.utf8.count == Int(widths[row]), line.utf8.allSatisfy({ $0 < 128 }) {
            return line.withUTF8 { bytes in
                var breaks: [Int] = []
                var start = 0
                while true {
                    let end = start + width - (start == 0 ? 0 : 2)
                    guard end < bytes.count else { return breaks }
                    let part = bytes[(start + end) / 2 ..< end]
                    // Prefer whitespace, then a natural break in a long name.
                    let last = part.lastIndex(of: 32) ?? part.lastIndex { [46, 44, 40, 47].contains($0) }
                    start = last.map { $0 + 1 } ?? end
                    breaks.append(start)
                }
            }
        }
        // Never split a composed character, even in a very long token.
        var breaks: [Int] = []
        var used = 0
        var offset = 0
        for character in line {
            let cells = character.unicodeScalars.reduce(0) { $0 + max(0, Int(wcwidth(Int32($1.value)))) }
            if used > 2, used + cells > width {
                breaks.append(offset)
                used = 2
            }
            used += cells
            offset += character.utf16.count
        }
        return breaks
    }

    @concurrent package static func file(_ path: String, content: String, version: String) async throws -> SourceLines {
        try SourceLines(path, text: SourceText(content), version: version)
    }

    @concurrent package static func patch(_ change: RecordedChange) async throws -> SourceLines {
        var text = [String]()
        var marks = [Mark]()
        var notes = [String]()
        if let note = change.note, !note.isEmpty {
            notes.append(note)
        }
        if let net = change.net {
            for hunk in net.hunks {
                try Task.checkCancellation()
                var old = hunk.oldStart
                var new = hunk.newStart
                let header = "@@ -\(old),\(hunk.oldLines) +\(new),\(hunk.newLines) @@"
                text.append(header + (hunk.section.map { " " + $0 } ?? ""))
                marks.append(Mark(before: nil, after: nil))
                for line in hunk.lines {
                    let removed = line.first == "-"
                    let added = line.first == "+"
                    guard removed || added || line.first == " ", old >= 0, new >= 0,
                          old < Int.max, new < Int.max else { throw DaemonError.invalid("Invalid patch lines.") }
                    marks.append(Mark(before: added ? nil : old, after: removed ? nil : new))
                    old += added ? 0 : 1
                    new += removed ? 0 : 1
                    text.append(String(line.dropFirst()))
                }
            }
            // The daemon cuts at the nearest UTF-8 boundary at or below 999 bytes.
            if text.contains(where: { $0.utf8.count >= 996 }) {
                notes.append("Diff lines are limited to 999 bytes. Open Source for the working text.")
            }
            if net.more > 0 {
                notes.append("\(net.more) more lines omitted.")
            }
            if text.isEmpty {
                notes.append("No net changes.")
            }
        } else if notes.isEmpty {
            notes.append("A diff is unavailable for this file.")
        }
        return try SourceLines(
            change.path,
            text: SourceText(patch: text),
            marks: marks,
            notice: notes.joined(separator: " "),
        )
    }

    private init(
        _ path: String, text: SourceText, marks: [Mark] = [], version: String? = nil, notice: String = "",
    ) throws {
        self.text = text
        self.marks = marks
        self.version = version
        var widths: [UInt16] = []
        var styles: [Int: [SourceStyle]] = [:]
        var largest = text.count
        var clipped = false
        let language = SourceStyle.dialect(path)
        widths.reserveCapacity(text.count)
        var styledBytes = 0
        var cost = text.memoryCost
        for i in text.indices {
            if i.isMultiple(of: 1024) {
                try Task.checkCancellation()
            }
            if !marks.isEmpty {
                largest = max(largest, marks[i].before ?? 0, marks[i].after ?? 0)
            }
            let bytes = text.bytes(i)
            if bytes.count > Self.displayLimit {
                clipped = true
            }
            let width = text.width(i, bytes: bytes)
            widths.append(UInt16(clamping: width))
            let heading = !marks.isEmpty && marks[i].before == nil && marks[i].after == nil
            if !heading, let language, bytes.count <= 2048, styledBytes < 512 << 10, !bytes.isEmpty {
                styledBytes += bytes.count + 1
                let runs = SourceStyle.lex(text.display(i), language)
                if !runs.isEmpty {
                    styles[i] = runs
                    cost += runs.count * MemoryLayout<SourceStyle>.stride + 64
                }
            }
        }
        self.styles = styles
        numbers = String(largest).count
        self.widths = widths
        widest = Int(widths.max() ?? 0)
        memoryCost = cost + widths.count * MemoryLayout<UInt16>.stride
        var messages = notice.isEmpty ? [] : [notice]
        if clipped {
            messages.append("Long lines are shortened. Copy includes the full lines.")
        }
        self.notice = messages.isEmpty ? nil : messages.joined(separator: " ")
    }
}

/// One UTF-8 buffer plus four bytes per line. A file just under the text
/// limit can still contain millions of newlines. Keep those rows cheap.
package struct SourceText: RandomAccessCollection, Sendable {
    private let data: [UInt8]
    private let ends: [UInt32]
    package var startIndex: Int {
        0
    }

    package var endIndex: Int {
        ends.count
    }

    fileprivate var memoryCost: Int {
        data.count + ends.count * MemoryLayout<UInt32>.stride
    }

    fileprivate init(_ content: String) throws {
        try Task.checkCancellation()
        guard content.utf8.count <= UInt32.max else { throw DaemonError.invalid("File too large.") }
        data = Array(content.utf8)
        var ends = [UInt32]()
        for i in data.indices where data[i] == 10 {
            if ends.count.isMultiple(of: 4096) {
                try Task.checkCancellation()
            }
            ends.append(UInt32(i))
        }
        // A terminal newline ends the last line. An empty file still has line 1.
        if data.last != 10 {
            ends.append(UInt32(data.count))
        }
        self.ends = ends
    }

    fileprivate init(patch: [String]) throws {
        var data = [UInt8]()
        var ends = [UInt32]()
        for line in patch {
            data.append(contentsOf: line.utf8)
            guard let end = UInt32(exactly: data.count) else { throw DaemonError.invalid("Diff too large.") }
            ends.append(end)
            data.append(10)
        }
        self.data = data
        self.ends = ends
    }

    fileprivate func bytes(_ i: Int) -> ArraySlice<UInt8> {
        let start = i == 0 ? 0 : Int(ends[i - 1]) + 1
        let end = Int(ends[i])
        let cr = end > start && end < data.count && data[end - 1] == 13
        return data[start ..< (cr ? end - 1 : end)]
    }

    package subscript(i: Int) -> String {
        String(bytes: bytes(i), encoding: .utf8) ?? ""
    }

    package func copy(_ selection: IndexSet) -> String {
        selection.rangeView.compactMap { rows -> String? in
            guard let first = rows.first, let last = rows.last,
                  indices.contains(first), indices.contains(last) else { return nil }
            return String(bytes: data[bytes(first).startIndex ..< bytes(last).endIndex], encoding: .utf8)
        }.joined(separator: "\n")
    }

    fileprivate func width(_ i: Int, bytes: ArraySlice<UInt8>) -> Int {
        if bytes.count <= SourceLines.displayLimit, bytes.allSatisfy({ 32 ... 126 ~= $0 }) {
            return bytes.count
        }
        return display(i).unicodeScalars.reduce(0) {
            $0 + (32 ... 126 ~= $1.value ? 1 : Swift.max(0, Int(wcwidth(Int32($1.value)))))
        }
    }

    package func display(_ i: Int) -> String {
        let raw = bytes(i)
        let limit = SourceLines.displayLimit
        let text: String
        if raw.count > limit {
            var end = raw.startIndex + limit
            while raw[end] & 0xC0 == 0x80 {
                end -= 1
            }
            text = (String(bytes: raw[..<end], encoding: .utf8) ?? "") + "…"
        } else {
            text = String(bytes: raw, encoding: .utf8) ?? ""
        }
        return text.utf8.contains(9) ? text.replacingOccurrences(of: "\t", with: "    ") : text
    }
}

package struct SourceStyle: Sendable {
    package enum Tone: Sendable { case comment, literal, keyword, number, type, name }
    package let range: NSRange
    package let tone: Tone

    fileprivate enum Dialect { case slash, hash, data }

    fileprivate static func dialect(_ path: String) -> Dialect? {
        switch (path as NSString).pathExtension.lowercased() {
        case "swift", "rs", "c", "h", "m", "mm", "cpp", "go", "ts", "tsx", "js", "jsx", "java", "kt": .slash
        case "py", "sh", "rb", "toml", "yaml", "yml": .hash
        case "json", "jsonl": .data
        default: nil
        }
    }

    private static let keywords = Set("""
    import package class enum struct actor interface extension protocol static fileprivate private public internal open
    func var let if else guard case switch while do catch try throw throws async await return break continue for in
    init deinit override final default where self super as is some any true false nil mut match use mod impl fn pub
    unsafe async const type typealias defer from def None True False pass except raise with export new null void
    """.split(whereSeparator: \.isWhitespace).map(String.init))

    private static let tokens = try? NSRegularExpression(
        pattern: #""(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|//|#|@?[a-zA-Z_]\w*|[0-9]+(?:\.[0-9]+)?"#,
    )

    fileprivate static func lex(_ line: String, _ language: Dialect) -> [Self] {
        let text = line as NSString
        var result = [Self]()
        var previous = ""
        tokens?.enumerateMatches(in: line, range: NSRange(location: 0, length: text.length)) { match, _, stop in
            guard let range = match?.range else { return }
            let word = text.substring(with: range)
            let tone: Tone
            defer { previous = word }
            if word == "//" && language == .slash || word == "#" && language == .hash {
                result.append(Self(
                    range: NSRange(location: range.location, length: text.length - range.location),
                    tone: .comment,
                ))
                stop.pointee = true
                return
            }
            if word.first == "\"" || word.first == "'" {
                tone = .literal
            } else if word.first?.isNumber == true {
                tone = .number
            } else if keywords.contains(word) || word.first == "@" {
                tone = .keyword
            } else if ["struct", "protocol", "class", "enum", "let", "var", "func", "fn"].contains(previous) {
                tone = .name
            } else if word.first?.isUppercase == true {
                tone = .type
            } else {
                return
            }
            result.append(Self(range: range, tone: tone))
        }
        return result
    }
}
