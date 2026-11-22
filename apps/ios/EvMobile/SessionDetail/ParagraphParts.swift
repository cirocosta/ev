import Foundation

/// A long paragraph as parts, cut after it is styled and not before. Cut as
/// Markdown source, a link or a span of code that runs across a cut is two
/// broken halves, and no scan of the source can tell every such span. Cut
/// as styled text, each part keeps the runs it holds: a link is a link on
/// both sides of a cut, and code is code.
///
/// A part ends after a sentence once it holds three quarters of `limit`,
/// else at any space or line break by `limit`, else in the middle of a word
/// by twice that. A line break weighs as much as a short line of text, so a
/// paragraph of many short lines is cut by its height too. One pass.
enum ParagraphParts {
    /// What a line break weighs, in characters.
    static let lineBreak = 40

    static func of(_ text: AttributedString, limit: Int) -> [AttributedString] {
        let characters = text.characters
        var parts: [AttributedString] = []
        var start = characters.startIndex
        var weight = 0
        // the last place a part could end: after a space or a line break.
        var gap: (after: AttributedString.Index, weight: Int)?
        var before: Character = " "
        var i = characters.startIndex
        func cut(at end: AttributedString.Index, weighing cutWeight: Int) {
            parts.append(AttributedString(text[start ..< end]))
            start = end
            weight -= cutWeight
            gap = nil
        }
        while i < characters.endIndex {
            let c = characters[i]
            let next = characters.index(after: i)
            weight += c.isNewline ? lineBreak : 1
            if c == " " || c.isNewline {
                gap = (next, weight)
                if weight >= limit * 3 / 4, c.isNewline || ".?!".contains(before) {
                    cut(at: next, weighing: weight)
                }
            }
            if weight >= limit, let place = gap {
                cut(at: place.after, weighing: place.weight)
            } else if weight >= limit * 2 {
                cut(at: next, weighing: weight)
            }
            before = c
            i = next
        }
        if start < characters.endIndex {
            let rest = AttributedString(text[start...])
            // a short remainder joins the part before it.
            if !parts.isEmpty, weight < limit / 8 {
                parts[parts.count - 1].append(rest)
            } else {
                parts.append(rest)
            }
        }
        return parts
    }

    /// What `text` weighs: its characters, with line breaks counted as
    /// lines.
    static func weight(of text: AttributedString) -> Int {
        text.characters.reduce(0) { $0 + ($1.isNewline ? lineBreak : 1) }
    }
}
