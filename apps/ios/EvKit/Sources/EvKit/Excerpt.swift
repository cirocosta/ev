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
        measuredHead(of: text, lines: lines, bytes: bytes).part
    }

    /// The last `lines` lines of `text`, `bytes` of UTF-8 at most; nil
    /// when the text is no more than that. A part cut inside a line starts
    /// with an ellipsis.
    public static func tail(of text: String, lines: Int, bytes: Int) -> String? {
        measuredTail(of: text, lines: lines, bytes: bytes).part
    }

    /// The head, and how many bytes and scalars were looked at for it.
    static func measuredHead(of text: String, lines: Int, bytes: Int) -> (part: String?, examined: Int) {
        let utf8 = text.utf8
        var i = utf8.startIndex
        var seen = 0
        var count = 0
        while i < utf8.endIndex {
            let end = lineEnd(at: i, in: utf8)
            if seen + max(end, 1) > bytes {
                // back to where a character certainly starts.
                var cut = scalar(at: i, in: utf8, forward: false)
                while !startsCharacter(cut, in: text) {
                    cut = text.unicodeScalars.index(before: cut)
                    seen += 1
                }
                return (text[..<cut] + "…", seen)
            }
            if end > 0 {
                count += 1
                if count == lines {
                    // before the line's end, a carriage return with it.
                    return (String(text[..<i]), seen)
                }
            }
            i = utf8.index(i, offsetBy: max(end, 1))
            seen += max(end, 1)
        }
        return (nil, seen)
    }

    /// The tail, and how many bytes and scalars were looked at for it.
    static func measuredTail(of text: String, lines: Int, bytes: Int) -> (part: String?, examined: Int) {
        let utf8 = text.utf8
        var i = utf8.endIndex
        var seen = 0
        var count = 0
        while i > utf8.startIndex {
            let end = lineEnd(before: i, in: utf8)
            if seen + max(end, 1) > bytes {
                // on to where a character certainly starts, within the part.
                var cut = scalar(at: i, in: utf8, forward: true)
                while !startsCharacter(cut, in: text) {
                    cut = text.unicodeScalars.index(after: cut)
                    seen += 1
                }
                return ("…" + text[cut...], seen)
            }
            if end > 0 {
                count += 1
                if count == lines {
                    return (String(text[i...]), seen)
                }
            }
            i = utf8.index(i, offsetBy: -max(end, 1))
            seen += max(end, 1)
        }
        return (nil, seen)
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

    /// The start of the scalar that holds byte `i`, or of the next one.
    private static func scalar(
        at i: String.UTF8View.Index, in utf8: String.UTF8View, forward: Bool
    ) -> String.UTF8View.Index {
        var i = i
        while i > utf8.startIndex, i < utf8.endIndex, UTF8.isContinuation(utf8[i]) {
            i = forward ? utf8.index(after: i) : utf8.index(before: i)
        }
        return i
    }

    /// Whether a character certainly starts at scalar `i`, judged by the
    /// two scalars around it. A cut elsewhere would break a letter from
    /// its accent, or a line's end in two.
    ///
    /// Moving by characters would say exactly, but one character can be
    /// a letter and a megabyte of combining marks, and walking it to its
    /// start and its end made a part of a few bytes cost the whole of it.
    /// Two scalars decide a boundary, except after a joiner (an emoji
    /// sequence), between two regional indicators (a flag), and before a
    /// letter of an Indic script after a mark (a conjunct): those depend
    /// on what comes before, and are not taken as a start. A part then
    /// leaves out a character it could have shown, never shows half of one.
    private static func startsCharacter(_ i: String.Index, in text: String) -> Bool {
        let scalars = text.unicodeScalars
        guard i > scalars.startIndex, i < scalars.endIndex else { return true }
        let (a, b) = (scalars[scalars.index(before: i)], scalars[i])
        if a.isASCII, b.isASCII {
            return !(a == "\r" && b == "\n")
        }
        if a == "\u{200D}" {
            return false
        }
        if b.properties.generalCategory == .otherLetter, marks.contains(a.properties.generalCategory) {
            return false
        }
        var pair = ""
        pair.unicodeScalars.append(a)
        pair.unicodeScalars.append(b)
        return pair.count == 2
    }

    /// What can stand between the letters of a conjunct, and some more.
    private static let marks: Set<Unicode.GeneralCategory> = [
        .nonspacingMark, .spacingMark, .enclosingMark, .format, .modifierLetter, .modifierSymbol,
    ]
}
