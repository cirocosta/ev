import EvKit
import SwiftUI

/// One row of the feed's lazy stack. The stack places rows it has not built
/// by guessing from those it has, and one row several screens tall at the
/// end of a feed made it take the feed for many times its height: the feed
/// opened past its last row, on a blank page, until a finger moved it. So
/// no row is that tall. An answer is a row for each of its blocks, a long
/// list is several rows, and what cannot be split, a long message or a
/// long block of code, starts folded where it is drawn.
struct FeedLine: Identifiable {
    enum Content {
        case item(FeedItem)
        /// One block of an answer.
        case prose(MarkdownBlock)
        /// A part of a long paragraph, already styled.
        case text(AttributedString)
        case tools([ToolItem])
    }

    let id: String
    /// The space above it, set by what it is and what it follows.
    let gap: CGFloat
    let content: Content

    /// The items of a list in one row at most.
    static let listItems = 8

    /// What a paragraph may weigh and still be one row, about a screen and
    /// a half of text (see `ParagraphParts.weight`). A heavier one is split.
    nonisolated static let paragraph = 1600

    /// Whether a paragraph's source could weigh more than a row may,
    /// counted as its styled text is: its bytes, which are at least its
    /// characters, and its line breaks as lines. A cheap pass over the
    /// source, so that only such a paragraph is styled to find out; a
    /// hundred one-letter lines are few bytes and still a tall row.
    nonisolated static func mayBeLong(_ source: String) -> Bool {
        var weight = 0
        for byte in source.utf8 {
            weight += byte == 0x0A ? ParagraphParts.lineBreak : 1
            if weight > paragraph {
                return true
            }
        }
        return false
    }

    /// The parts of a long paragraph, styled once for each text: the
    /// feed's lines are made again with every row the history gains.
    static func parts(ofParagraph text: String) -> [AttributedString] {
        if let hit = partsCache.object(forKey: text as NSString) {
            return hit.parts
        }
        let styled = MarkdownText.styled(text)
        let parts = ParagraphParts.weight(of: styled) > paragraph
            ? ParagraphParts.of(styled, limit: paragraph) : [styled]
        partsCache.setObject(Parts(parts), forKey: text as NSString, cost: text.utf8.count)
        return parts
    }

    private nonisolated(unsafe) static let partsCache: NSCache<NSString, Parts> = {
        let cache = NSCache<NSString, Parts>()
        cache.totalCostLimit = 1 << 20
        return cache
    }()

    private final class Parts {
        let parts: [AttributedString]
        init(_ parts: [AttributedString]) {
            self.parts = parts
        }
    }

    /// The rows of `blocks`, in order. The parse of an answer is cached,
    /// so this costs a lookup per answer once each was parsed.
    static func lines(of blocks: [FeedBlock]) -> [FeedLine] {
        var out: [FeedLine] = []
        out.reserveCapacity(blocks.count)
        var before: Space.Kind?
        // adds a line under what came before it.
        func add(_ id: String, _ content: Content, _ kind: Space.Kind, gap: CGFloat? = nil) {
            out.append(FeedLine(id: id, gap: gap ?? Space.between(before, kind), content: content))
            before = kind
        }
        for block in blocks {
            switch block {
            case let .tools(id, tools):
                add(id, .tools(tools), .aside)
            case let .item(item):
                guard case let .assistant(text) = item.kind else {
                    add(item.id, .item(item), Space.kind(of: item))
                    continue
                }
                for (i, part) in MarkdownBlock.cached(text).enumerated() {
                    if case let .paragraph(whole) = part, mayBeLong(whole) {
                        // a paragraph of a page or more, in parts that
                        // follow each other like lines of one.
                        let some = parts(ofParagraph: whole)
                        if some.count > 1 {
                            for (j, piece) in some.enumerated() {
                                add("\(item.id)-\(i)-\(j)", .text(piece), .prose, gap: j == 0 ? nil : 0)
                            }
                            continue
                        }
                    }
                    guard case let .list(items) = part, items.count > listItems else {
                        add("\(item.id)-\(i)", .prose(part), .prose)
                        continue
                    }
                    // a long list in parts, each as far from the last as
                    // one item of a list is from the next.
                    for start in stride(from: 0, to: items.count, by: listItems) {
                        let some = Array(items[start ..< min(start + listItems, items.count)])
                        add("\(item.id)-\(i)-\(start)", .prose(.list(some)), .prose, gap: start == 0 ? nil : Space.item)
                    }
                }
            }
        }
        return out
    }
}

/// The feed's vertical rhythm. Every row is a kind, and the space between
/// two rows is the larger of what each kind asks around itself: text of one
/// answer sits close, an aside about tools a little apart, and a message or the
/// end of a turn opens a new passage. The distances are the scale's.
extension Space {
    enum Kind {
        /// A block of an answer.
        case prose
        /// A quiet line about tool calls.
        case aside
        /// A card that asks for something: a question, a call to decide.
        case card
        /// The line that ends a turn.
        case turnEnd
        /// A message from a person.
        case message
    }

    /// What a kind asks above and below itself.
    static func around(_ kind: Kind) -> CGFloat {
        switch kind {
        case .prose: block
        // a line about steps is a pause between two stretches of prose,
        // not another paragraph of it: it gets a little more room.
        case .aside, .card: card
        case .turnEnd, .message: passage
        }
    }

    /// The space between a row and the one after it; none above the first.
    static func between(_ before: Kind?, _ after: Kind) -> CGFloat {
        guard let before else { return 0 }
        return max(around(before), around(after))
    }

    static func kind(of item: FeedItem) -> Kind {
        switch item.kind {
        case .user: .message
        case .assistant: .prose
        case .tool, .question: .card
        case .turnEnd: .turnEnd
        case .notice: .aside
        }
    }

    /// The kind of a line, to space what follows the feed's last line.
    static func kind(of line: FeedLine) -> Kind {
        switch line.content {
        case let .item(item): kind(of: item)
        case .prose, .text: .prose
        case .tools: .aside
        }
    }
}

/// The view of one line: always one view, whatever the line.
struct FeedLineRow: View {
    let line: FeedLine
    let model: SessionModel

    var body: some View {
        Group {
            switch line.content {
            case let .item(item):
                FeedRow(item: item, model: model)
            case let .prose(block):
                MarkdownText.row(block)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .textSelection(.enabled)
            case let .text(part):
                Text(part)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .textSelection(.enabled)
            case let .tools(tools):
                ToolGroupRow(tools: tools)
            }
        }
        .padding(.top, line.gap)
    }
}
