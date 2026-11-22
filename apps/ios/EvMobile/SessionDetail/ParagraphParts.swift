import Foundation

/// A long paragraph as parts, which joined give back the text exactly: each
/// keeps the space it ends with. A part ends after a sentence once it is
/// three quarters of `limit` long, and not inside `code`, *emphasis*,
/// **strong** text or a [link](address), whose marks style only in one
/// piece: cut inside one, each half shows its marks as written, and a link
/// cut in two is no link. So text is never cut inside a mark or a word:
/// where no place to end a part comes, the part runs on, and the feed
/// shows a part that long folded (see `FeedLineRow`).
/// One pass over the text.
struct ParagraphParts {
    /// Where a part could end, and what it holds up to there.
    private struct Place {
        var after: String.Index
        var length: Int
        var ticks: Int
        var stars: Int
        var singles: Int
    }

    private let text: String
    private let limit: Int
    private var parts: [String] = []
    private var start: String.Index
    private var length = 0
    private var ticks = 0
    private var stars = 0
    /// Asterisks that stand alone: each opens or closes emphasis.
    private var singles = 0
    private var starBefore = false
    /// Inside a link: 1 in its label, 2 in its address.
    private var link = 0
    /// The last space where no mark was open.
    private var whole: Place?

    static func of(_ text: String, limit: Int) -> [String] {
        var split = ParagraphParts(text: text, limit: limit)
        var before: Character = " "
        var i = text.startIndex
        while i < text.endIndex {
            let next = text.index(after: i)
            split.take(text[i], after: before, next: next)
            before = text[i]
            i = next
        }
        return split.finished()
    }

    private init(text: String, limit: Int) {
        self.text = text
        self.limit = limit
        start = text.startIndex
    }

    private mutating func take(_ c: Character, after before: Character, next: String.Index) {
        length += 1
        if c == "`" {
            ticks += 1
        }
        marks(c, after: before)
        let here = Place(after: next, length: length, ticks: ticks, stars: stars, singles: singles)
        if c == " ", ticks.isMultiple(of: 2), stars.isMultiple(of: 2), singles.isMultiple(of: 2), link == 0 {
            whole = here
            if length >= limit * 3 / 4, ".?!".contains(before) {
                return cut(here)
            }
        }
        // not for a few words: a part that short would stand alone as a
        // line of its own above the rest.
        if length >= limit, let whole, whole.length >= limit / 2 {
            cut(whole)
        }
    }

    /// Counts the marks that must not be parted from their pair.
    private mutating func marks(_ c: Character, after before: Character) {
        // two asterisks open or close strong text; one alone, emphasis.
        if c == "*", starBefore {
            stars += 1
            starBefore = false
        } else {
            if starBefore {
                singles += 1
            }
            starBefore = c == "*"
        }
        switch (link, c) {
        case (0, "["): link = 1
        case (1, "("): link = before == "]" ? 2 : 1
        case (2, ")"): link = 0
        // a bracket that closed without an address was no link.
        case (1, _) where before == "]": link = c == "[" ? 1 : 0
        default: break
        }
    }

    /// Ends the part at `place` and carries on with what follows it.
    private mutating func cut(_ place: Place) {
        parts.append(String(text[start ..< place.after]))
        start = place.after
        length -= place.length
        ticks -= place.ticks
        stars -= place.stars
        singles -= place.singles
        whole = nil
    }

    private mutating func finished() -> [String] {
        guard start < text.endIndex else { return parts }
        let rest = String(text[start...])
        // a short remainder joins the part before it.
        if let last = parts.last, rest.count < limit / 8 {
            parts[parts.count - 1] = last + rest
        } else {
            parts.append(rest)
        }
        return parts
    }
}
