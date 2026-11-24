@testable import EvKit
import Testing

/// Text that fits is shown whole: no part of it is made.
@Test func shortTextHasNoExcerpt() {
    #expect(Excerpt.head(of: "one\ntwo", lines: 3, bytes: 100) == nil)
    #expect(Excerpt.tail(of: "one\ntwo", lines: 3, bytes: 100) == nil)
    #expect(Excerpt.head(of: "", lines: 3, bytes: 100) == nil)
    #expect(Excerpt.tail(of: "", lines: 3, bytes: 100) == nil)
    // as many lines as fit, and as many bytes.
    #expect(Excerpt.head(of: "1\n2\n3", lines: 3, bytes: 5) == nil)
    #expect(Excerpt.tail(of: "1\n2\n3", lines: 3, bytes: 5) == nil)
}

/// Code keeps its first lines, an output its last.
@Test func manyLinesAreCutByLines() {
    let text = (1 ... 10).map(String.init).joined(separator: "\n")
    #expect(Excerpt.head(of: text, lines: 3, bytes: 100) == "1\n2\n3")
    #expect(Excerpt.tail(of: text, lines: 3, bytes: 100) == "8\n9\n10")
}

/// One line of 64 KiB, a result of one-line JSON, has no line to be cut
/// at: it is cut by its size, and the cut shows.
@Test func oneLongLineIsCutBySize() throws {
    let line = String(repeating: "x", count: 64 << 10)
    let head = try #require(Excerpt.head(of: line, lines: 30, bytes: 4096))
    #expect(head == String(repeating: "x", count: 4096) + "…")
    let tail = try #require(Excerpt.tail(of: line, lines: 8, bytes: 2048))
    #expect(tail == "…" + String(repeating: "x", count: 2048))
}

/// A long last line after short ones: the lines are few, the text is not.
@Test func aLongLineAmongShortOnesIsCutBySize() throws {
    let long = String(repeating: "y", count: 10000)
    let tail = try #require(Excerpt.tail(of: "a\nb\n" + long, lines: 8, bytes: 2048))
    #expect(tail == "…" + String(repeating: "y", count: 2048))
    let head = try #require(Excerpt.head(of: long + "\na\nb", lines: 30, bytes: 4096))
    #expect(head == String(repeating: "y", count: 4096) + "…")
    // the size is spent on whole lines first, where there are some.
    let mixed = try #require(Excerpt.tail(of: long + "\nlast", lines: 8, bytes: 8))
    #expect(mixed == "…yyy\nlast")
}

/// A log with the line ends of Windows is lines too, and no part of it
/// starts or ends inside one of those ends.
@Test func carriageReturnsEndLinesToo() {
    let log = (1 ... 10).map { "line \($0)" }.joined(separator: "\r\n")
    #expect(Excerpt.tail(of: log, lines: 2, bytes: 100) == "line 9\r\nline 10")
    #expect(Excerpt.head(of: log, lines: 2, bytes: 100) == "line 1\r\nline 2")
}

/// Every line end Swift knows ends a line here too, a CRLF as one: a
/// text of lone carriage returns or of line separators is as many lines
/// as it shows, and is cut by them.
@Test(arguments: ["\n", "\r\n", "\r", "\u{2028}", "\u{2029}", "\u{85}", "\u{0B}", "\u{0C}"])
func everyLineEndEndsALine(end: String) throws {
    #expect(end.allSatisfy(\.isNewline) && end.count == 1)
    let lines = (0 ..< 100).map { String($0 % 10) }
    let text = lines.joined(separator: end)
    let head = try #require(Excerpt.head(of: text, lines: 3, bytes: 4096))
    #expect(head == lines[..<3].joined(separator: end))
    let tail = try #require(Excerpt.tail(of: text, lines: 3, bytes: 4096))
    #expect(tail == lines[97...].joined(separator: end))
    // a line end that the text ends with ends the last line.
    #expect(Excerpt.tail(of: text + end, lines: 1, bytes: 4096) == "")
    #expect(Excerpt.head(of: end + text, lines: 1, bytes: 4096) == "")
    // as many lines as asked for: shown whole.
    #expect(Excerpt.head(of: lines[..<3].joined(separator: end), lines: 3, bytes: 4096) == nil)
    #expect(Excerpt.tail(of: lines[..<3].joined(separator: end), lines: 3, bytes: 4096) == nil)
    // a long line between them is still cut by size.
    let long = String(repeating: "x", count: 10000)
    #expect(Excerpt.head(of: long + end + "a", lines: 8, bytes: 16) == String(repeating: "x", count: 16) + "…")
    #expect(Excerpt.tail(of: "a" + end + long, lines: 8, bytes: 16) == "…" + String(repeating: "x", count: 16))
}

/// A cut by size falls between characters: never inside one, however
/// many bytes or scalars it is made of.
@Test func aCutBySizeKeepsCharactersWhole() throws {
    let family = "👨‍👩‍👧‍👦"
    let text = String(repeating: family, count: 100)
    for bytes in 1 ... 60 {
        let head = try #require(Excerpt.head(of: text, lines: 8, bytes: bytes))
        let tail = try #require(Excerpt.tail(of: text, lines: 8, bytes: bytes))
        let whole = String(repeating: family, count: bytes / family.utf8.count)
        #expect(head == whole + "…", "\(bytes)")
        #expect(tail == "…" + whole, "\(bytes)")
    }
    #expect(Excerpt.head(of: "é\r\né", lines: 8, bytes: 3) == "é…")
    #expect(Excerpt.tail(of: "é\r\né", lines: 8, bytes: 3) == "…é")
}

/// The work is bounded by the size asked for, not by the text's.
@Test func aPartIsNoLargerThanAsked() throws {
    let log = String(repeating: "0123456789\n", count: 100_000)
    let head = try #require(Excerpt.head(of: log, lines: 30, bytes: 4096))
    let tail = try #require(Excerpt.tail(of: log, lines: 8, bytes: 2048))
    #expect(head.utf8.count <= 4096 + 3)
    #expect(tail.utf8.count <= 2048 + 3)
}

/// The work is bounded by the size asked for even where the cut falls
/// inside one character of many scalars, a letter with a run of
/// combining marks of any length: the part leaves that character out
/// rather than walk all of it to find where it starts and ends.
@Test(arguments: [8 << 10, 64 << 10, 256 << 10, 1 << 20])
func aLongCharacterAtTheCutCostsNoMore(size: Int) {
    // U+0301, a combining acute accent, is two bytes.
    let text = "abc e" + String(repeating: "\u{301}", count: size / 2) + " xyz"
    #expect(text.count == 9)
    let head = Excerpt.measuredHead(of: text, lines: 30, bytes: 4096)
    #expect(head.part == "abc …")
    #expect(head.examined <= 2 * 4096, "\(head.examined) of \(text.utf8.count)")
    let tail = Excerpt.measuredTail(of: text, lines: 8, bytes: 2048)
    #expect(tail.part == "… xyz")
    #expect(tail.examined <= 2 * 2048, "\(tail.examined) of \(text.utf8.count)")
}

/// Judged by the scalars around it, a cut by size is where moving by
/// characters puts it, in text of many scripts. Where two scalars cannot
/// tell, in a run of flags or an Indic conjunct, a part may leave out a
/// character more, and never shows a part of one.
@Test func aCutBySizeIsWhereCharactersSayItIs() throws {
    let exact = [
        "plain ascii, a log line of a build",
        "cafe\u{301} and café, naïve résumé",
        "日本語のテキストと漢字の行",
        "Привет, мир: строка журнала",
        "👍🏽 👨‍👩‍👧‍👦👩🏻‍💻 ok 🧑‍🤝‍🧑",
        "a\r\nb\rc\u{2028}d",
    ]
    let sound = ["🇺🇸🇫🇷🇩🇪🇯🇵🇧🇷", "नमस्ते क्षत्रिय स्त्री", "x\u{200D}y 👨\u{200D}"]
    for (texts, isExact) in [(exact, true), (sound, false)] {
        for text in texts {
            let chars = Array(text)
            for bytes in 1 ..< text.utf8.count {
                let head = try #require(Excerpt.head(of: text, lines: 8, bytes: bytes)).dropLast()
                let tail = try #require(Excerpt.tail(of: text, lines: 8, bytes: bytes)).dropFirst()
                // whole characters of the text, and no more bytes than asked.
                #expect(Array(chars.prefix(head.count)) == Array(head), "\(text) \(bytes)")
                #expect(Array(chars.suffix(tail.count)) == Array(tail), "\(text) \(bytes)")
                #expect(head.utf8.count <= bytes && tail.utf8.count <= bytes)
                guard isExact else { continue }
                // and as many of them as fit.
                let fit = { (part: ArraySlice<Character>) in
                    part.reduce(0) { $0 + $1.utf8.count } <= bytes
                }
                var most = 0
                while most < chars.count, fit(chars[..<(most + 1)]) {
                    most += 1
                }
                var last = 0
                while last < chars.count, fit(chars[(chars.count - last - 1)...]) {
                    last += 1
                }
                #expect(head.count == most, "\(text) \(bytes)")
                #expect(tail.count == last, "\(text) \(bytes)")
            }
        }
    }
}
