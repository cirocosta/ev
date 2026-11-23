/// The part of a long text that a row of the feed shows: the first lines
/// of code, the last lines of an output. The rest opens in a sheet.
///
/// A part is bounded by its lines and by its size. Lines alone let one
/// line through whole, and a result of one-line JSON is 64 KiB of one
/// line. And only as much of the text is read as the part may hold: a row
/// is drawn far more often than its text changes, and a log is long.
///
/// A line ends where Swift says one does (`Character.isNewline`): at a
/// line feed, a carriage return, a CRLF counted once, a vertical tab, a
/// form feed, a next line, or a line or paragraph separator.
public enum Excerpt {
    /// The first `lines` lines of `text`, `bytes` of UTF-8 at most; nil
    /// when the text is no more than that. A part cut inside a line ends
    /// with an ellipsis.
    public static func head(of text: String, lines: Int, bytes: Int) -> String? {
        let utf8 = text.utf8
        var i = utf8.startIndex
        var seen = 0
        var count = 0
        while i < utf8.endIndex {
            let end = lineEnd(at: i, in: utf8)
            if seen + max(end, 1) > bytes {
                return text[..<floor(i, in: text)] + "…"
            }
            if end > 0 {
                count += 1
                if count == lines {
                    // before the line's end, a carriage return with it.
                    return String(text[..<i])
                }
            }
            i = utf8.index(i, offsetBy: max(end, 1))
            seen += max(end, 1)
        }
        return nil
    }

    /// The last `lines` lines of `text`, `bytes` of UTF-8 at most; nil
    /// when the text is no more than that. A part cut inside a line starts
    /// with an ellipsis.
    public static func tail(of text: String, lines: Int, bytes: Int) -> String? {
        let utf8 = text.utf8
        var i = utf8.endIndex
        var seen = 0
        var count = 0
        while i > utf8.startIndex {
            let end = lineEnd(before: i, in: utf8)
            if seen + max(end, 1) > bytes {
                let whole = floor(i, in: text)
                return "…" + text[(whole == i ? i : text.index(after: whole))...]
            }
            if end > 0 {
                count += 1
                if count == lines {
                    return String(text[i...])
                }
            }
            i = utf8.index(i, offsetBy: -max(end, 1))
            seen += max(end, 1)
        }
        return nil
    }

    /// The bytes of the line end that starts at `i`: 0 where none does.
    private static func lineEnd(at i: String.UTF8View.Index, in utf8: String.UTF8View) -> Int {
        let next = { (n: Int) -> UInt8? in
            utf8.index(i, offsetBy: n, limitedBy: utf8.endIndex).flatMap { $0 < utf8.endIndex ? utf8[$0] : nil }
        }
        switch utf8[i] {
        case 0x0A, 0x0B, 0x0C: return 1
        case 0x0D: return next(1) == 0x0A ? 2 : 1
        // U+0085, next line.
        case 0xC2: return next(1) == 0x85 ? 2 : 0
        // U+2028 and U+2029, the line and paragraph separators.
        case 0xE2: return next(1) == 0x80 && (next(2) == 0xA8 || next(2) == 0xA9) ? 3 : 0
        default: return 0
        }
    }

    /// The bytes of the line end that ends at `i`: 0 where none does.
    private static func lineEnd(before i: String.UTF8View.Index, in utf8: String.UTF8View) -> Int {
        let back = { (n: Int) -> UInt8? in
            utf8.index(i, offsetBy: -n, limitedBy: utf8.startIndex).map { utf8[$0] }
        }
        switch back(1) {
        case 0x0A: return back(2) == 0x0D ? 2 : 1
        case 0x0B, 0x0C, 0x0D: return 1
        case 0x85: return back(2) == 0xC2 ? 2 : 0
        case 0xA8, 0xA9: return back(2) == 0x80 && back(3) == 0xE2 ? 3 : 0
        default: return 0
        }
    }

    /// Where the character that holds byte `i` starts: `i` itself when it
    /// is between two characters. A cut elsewhere would break a letter
    /// from its accent, or a line's end in two.
    private static func floor(_ i: String.Index, in text: String) -> String.Index {
        // moving by characters rounds a position down to one's start.
        text.index(before: text.index(after: i))
    }
}
