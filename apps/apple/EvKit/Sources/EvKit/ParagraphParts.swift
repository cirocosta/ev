import Foundation

/// Split styled paragraphs so a link or code span keeps its attributes
/// on both sides of a cut. Each client chooses the weight of a part.
public enum ParagraphParts {
    /// A line break weighs as much as a short line of text.
    public static let lineBreak = 40

    /// Prefer sentence endings after three quarters of the target weight,
    /// then gaps at the target, and finally a cut inside a long word at
    /// twice the target. Join a short remainder to the preceding part.
    /// Clamp the target to 1...Int.max / 3 to keep these thresholds in range.
    public static func of(_ text: AttributedString, limit: Int) -> [AttributedString] {
        let limit = min(max(1, limit), Int.max / 3)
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

    /// Count each character once, except for the heavier line breaks.
    public static func weight(of text: AttributedString) -> Int {
        text.characters.reduce(0) { $0 + ($1.isNewline ? lineBreak : 1) }
    }
}
