import EvKit
import SwiftUI

/// One row of the feed's lazy stack. The stack places rows it has not built
/// by guessing from those it has, and one row several screens tall at the
/// end of a feed made it take the feed for many times its height: the feed
/// opened past its last row, on a blank page, until a finger moved it. So
/// no row is that tall. An answer is a row for each of its blocks, a long
/// list is several rows, and what cannot be split, a long message or a
/// long block of code, starts folded where it is drawn.
enum FeedLine: Identifiable {
    case item(FeedItem)
    /// One block of an answer, or a part of one; `gap` is the space to
    /// keep above it, nil for the first of an answer.
    case prose(id: String, MarkdownBlock, gap: CGFloat?)
    case tools(id: String, [ToolItem])

    var id: String {
        switch self {
        case let .item(item): item.id
        case let .prose(id, _, _), let .tools(id, _): id
        }
    }

    /// The items of a list in one row at most.
    static let listItems = 8

    /// The characters of a paragraph in one row at most, about a screen
    /// and a half of text.
    static let paragraph = 1600

    /// A long paragraph as parts of about three quarters of that, each ending with a
    /// sentence and none ending inside `code` or **strong** text, whose
    /// marks have to stay in one piece to be styled.
    static func parts(ofParagraph text: String) -> [String] {
        var out: [String] = []
        var part = ""
        for sentence in text.split(separator: " ", omittingEmptySubsequences: false) {
            part += part.isEmpty ? sentence : " " + sentence
            let ends = sentence.hasSuffix(".") || sentence.hasSuffix("?") || sentence.hasSuffix("!")
            let whole = part.count(where: { $0 == "`" }).isMultiple(of: 2)
                && part.components(separatedBy: "**").count % 2 == 1
            if ends, whole, part.count >= paragraph * 3 / 4 {
                out.append(part)
                part = ""
            }
        }
        if !part.isEmpty {
            // a short remainder joins the part before it.
            if let last = out.last, part.count < paragraph / 8 {
                out[out.count - 1] = last + " " + part
            } else {
                out.append(part)
            }
        }
        return out
    }

    /// The rows of `blocks`, in order. The parse of an answer is cached,
    /// so this costs a lookup per answer once each was parsed.
    static func lines(of blocks: [FeedBlock]) -> [FeedLine] {
        var out: [FeedLine] = []
        out.reserveCapacity(blocks.count)
        for block in blocks {
            switch block {
            case let .tools(id, tools):
                out.append(.tools(id: id, tools))
            case let .item(item):
                guard case let .assistant(text) = item.kind else {
                    out.append(.item(item))
                    continue
                }
                for (i, part) in MarkdownBlock.cached(text).enumerated() {
                    // blocks of an answer sit ten points apart.
                    let gap: CGFloat? = i == 0 ? nil : 10
                    if case let .paragraph(whole) = part, whole.count > paragraph {
                        // a paragraph of a page or more, in parts that
                        // follow each other like lines of one.
                        for (j, some) in parts(ofParagraph: whole).enumerated() {
                            out.append(.prose(id: "\(item.id)-\(i)-\(j)", .paragraph(some), gap: j == 0 ? gap : 0))
                        }
                        continue
                    }
                    guard case let .list(items) = part, items.count > listItems else {
                        out.append(.prose(id: "\(item.id)-\(i)", part, gap: gap))
                        continue
                    }
                    // a long list in parts, each as far from the last as
                    // one item of a list is from the next.
                    for start in stride(from: 0, to: items.count, by: listItems) {
                        let some = Array(items[start ..< min(start + listItems, items.count)])
                        out.append(.prose(id: "\(item.id)-\(i)-\(start)", .list(some), gap: start == 0 ? gap : 6))
                    }
                }
            }
        }
        return out
    }
}

/// The view of one line: always one view, whatever the line.
struct FeedLineRow: View {
    let line: FeedLine
    let model: SessionModel

    var body: some View {
        switch line {
        case let .item(item):
            FeedRow(item: item, model: model)
        case let .prose(_, block, gap):
            MarkdownText.row(block)
                .frame(maxWidth: .infinity, alignment: .leading)
                // the stack spaces rows wider than blocks sit in an answer.
                .padding(.top, gap.map { $0 - FeedRow.spacing } ?? 0)
                .textSelection(.enabled)
        case let .tools(_, tools):
            ToolGroupRow(tools: tools)
        }
    }
}
