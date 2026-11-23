/// The part of a long text that a row of the feed shows: the first lines
/// of code, the last lines of an output. The rest opens in a sheet.
///
/// A part is bounded by its lines and by its size. Lines alone let one
/// line through whole, and a result of one-line JSON is 64 KiB of one
/// line. And only as much of the text is read as the part may hold: a row
/// is drawn far more often than its text changes, and a log is long.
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
            if seen == bytes {
                return text[..<floor(i, in: text)] + "…"
            }
            if utf8[i] == 0x0A {
                count += 1
                if count == lines {
                    // before the line's end, a carriage return with it.
                    return String(text[..<floor(i, in: text)])
                }
            }
            i = utf8.index(after: i)
            seen += 1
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
            if seen == bytes {
                let whole = floor(i, in: text)
                return "…" + text[(whole == i ? i : text.index(after: whole))...]
            }
            let before = utf8.index(before: i)
            if utf8[before] == 0x0A {
                count += 1
                if count == lines {
                    return String(text[i...])
                }
            }
            i = before
            seen += 1
        }
        return nil
    }

    /// Where the character that holds byte `i` starts: `i` itself when it
    /// is between two characters. A cut elsewhere would break a letter
    /// from its accent, or a line's end in two.
    private static func floor(_ i: String.Index, in text: String) -> String.Index {
        // moving by characters rounds a position down to one's start.
        text.index(before: text.index(after: i))
    }
}
