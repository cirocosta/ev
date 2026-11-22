import EvKit
import SwiftUI

/// One row of the feed's lazy stack. A lazy stack places the rows it has
/// not built yet by guessing their number and height, and guesses well
/// only when each element it is given is one row. An answer handed over
/// as one element that unfolds into a row per block made the guess of a
/// long history several screens too tall, and the feed opened past its
/// last row, on a blank page. So the feed is flattened first: an answer
/// is as many elements as it has blocks.
enum FeedLine: Identifiable {
    case item(FeedItem)
    /// One block of an answer; `first` is its first.
    case prose(id: String, MarkdownBlock, first: Bool)
    case tools(id: String, [ToolItem])

    var id: String {
        switch self {
        case let .item(item): item.id
        case let .prose(id, _, _), let .tools(id, _): id
        }
    }

    /// How many lines the end of the feed holds at least and at most.
    static let tail = 40 ... 160

    /// Where the end of the feed starts among `count` lines, given where
    /// it started. It stays put while lines are added, so a row keeps its
    /// place in the view tree and its state; once the end has grown long
    /// it moves up in one step, back to its least length.
    static func tailStart(after previous: Int, count: Int) -> Int {
        let length = count - previous
        if previous <= count, length <= tail.upperBound, length >= min(count, tail.lowerBound) {
            return previous
        }
        return max(0, count - tail.lowerBound)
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
                    out.append(.prose(id: "\(item.id)-\(i)", part, first: i == 0))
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
        case let .prose(_, block, first):
            MarkdownText.row(block)
                .frame(maxWidth: .infinity, alignment: .leading)
                // the stack spaces rows wider than blocks sit in an answer.
                .padding(.top, first ? 0 : 10 - FeedRow.spacing)
                .textSelection(.enabled)
        case let .tools(_, tools):
            ToolGroupRow(tools: tools)
        }
    }
}
