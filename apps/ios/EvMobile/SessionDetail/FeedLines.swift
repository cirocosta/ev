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
        case imageText([GitHubImagePart])
        /// A run of calls and reasoning, and what the agent said right after it: nil
        /// while nothing follows the run, empty when what follows is not
        /// the agent's words. `record` is the journal record of those
        /// words, 0 without them: it names them for the phrase's cache.
        case work(WorkRun, after: String?, record: UInt64)
    }

    let id: String
    /// The space above it, set by what it is and what it follows.
    let gap: CGFloat
    let content: Content
    /// The answer a line of prose belongs to: its record and its words,
    /// for what a long press offers.
    var answer: Answer?
    /// Shown beside the line when the feed is drawn aside, as Messages
    /// shows its times: when a message was sent, how long a turn worked.
    var stamp: String?
    /// The turn this line is the last of, when that turn ended well.
    var endsTurn: String?

    struct Answer {
        let id: String
        let text: String
        /// The record of the answer: where a fork from it is cut.
        let seq: UInt64
    }

    /// The rows of a table in one row of the feed at most: a row of a
    /// table can be a paragraph in each cell.
    nonisolated static let tableRows = 3

    /// The items of a list in one row at most.
    nonisolated static let listItems = 8

    /// What a paragraph may weigh and still be one row, about a screen and
    /// a half of text (see `ParagraphParts.weight`). A heavier one is split.
    nonisolated static let paragraph = 1600

    /// What the agent said right after block `n`: its account of the run
    /// of calls there. Nil while the run is the feed's last block; empty
    /// when something else follows it. With its words, their record. The
    /// preamble of the next run is about that run, not this one.
    private static func said(after n: Int, in blocks: [FeedBlock]) -> (text: String?, record: UInt64) {
        guard n + 1 < blocks.count else { return (nil, 0) }
        if case let .item(item) = blocks[n + 1], case let .assistant(text) = item.kind, !item.isPreamble {
            return (text, item.seq)
        }
        return ("", 0)
    }

    /// A person's message.
    var isMessage: Bool {
        if case let .item(item) = content, case .user = item.kind {
            return true
        }
        return false
    }

    /// Something a turn wrote or did: prose, or a run of calls.
    var isOutput: Bool {
        switch content {
        case .prose, .text, .imageText, .work: true
        case .item: false
        }
    }

    /// Marks the last line as the end of a turn that ended well, and says
    /// so; false for any other item.
    private static func mark(_ item: FeedItem, on out: inout [FeedLine]) -> Bool {
        guard case let .turnEnd(summary) = item.kind, summary.end.status == "done" else {
            return false
        }
        // a message queued while the turn still ran sits after the turn's
        // last line: it is someone's message, with its own time, and not
        // where this turn ended.
        guard let last = out.lastIndex(where: { !$0.isMessage }), out[last].isOutput, out[last].endsTurn == nil
        else {
            // a turn that left no line keeps a small one for its end.
            return false
        }
        out[last].stamp = stamp(summary.seconds, at: item.time)
        out[last].endsTurn = summary.end.id
        return true
    }

    /// "4s · 10:12 AM", or the time alone.
    static func stamp(_ seconds: Double?, at time: String) -> String? {
        let clock = clock(of: time)
        let parts = [seconds.map(TurnEndRow.duration), clock].compactMap(\.self)
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// A record's time as a clock reads it, "10:12 AM". Kept: the feed's
    /// lines are made again with every record, and parsing and formatting
    /// a date for each message and turn each time adds up on a long one.
    private static func clock(of time: String) -> String? {
        _ = forgetsOnChange
        if let hit = clocks.object(forKey: time as NSString) {
            return hit as String
        }
        guard let clock = EvTime.parse(time)?.formatted(date: .omitted, time: .shortened) else { return nil }
        clocks.setObject(clock as NSString, forKey: time as NSString)
        return clock
    }

    nonisolated(unsafe) static let clocks: NSCache<NSString, NSString> = {
        let cache = NSCache<NSString, NSString>()
        cache.countLimit = 4096
        return cache
    }()

    /// A clock read in another language, hour cycle or time zone is not
    /// the one kept: a change of any empties the cache, and the next lines
    /// read the clock afresh. Watched from the first clock read.
    nonisolated(unsafe) static let forgetsOnChange: [NSObjectProtocol] = [
        NSLocale.currentLocaleDidChangeNotification, Notification.Name.NSSystemTimeZoneDidChange,
    ].map { name in
        NotificationCenter.default.addObserver(forName: name, object: nil, queue: nil) { _ in
            clocks.removeAllObjects()
        }
    }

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
        cachedParts(of: text).parts
    }

    private static func cachedParts(of text: String) -> Parts {
        if let hit = partsCache.object(forKey: text as NSString) {
            return hit
        }
        let styled = MarkdownText.styled(text)
        let parts = ParagraphParts.weight(of: styled) > paragraph
            ? ParagraphParts.of(styled, limit: paragraph) : [styled]
        let result = Parts(parts, source: text)
        partsCache.setObject(result, forKey: text as NSString, cost: text.utf8.count)
        return result
    }

    private nonisolated(unsafe) static let partsCache: NSCache<NSString, Parts> = {
        let cache = NSCache<NSString, Parts>()
        cache.totalCostLimit = 1 << 20
        return cache
    }()

    private final class Parts {
        let parts: [AttributedString]
        /// Only split rows containing an image need anything beyond Text(part).
        private(set) var images: [Int: [GitHubImagePart]] = [:]

        init(_ parts: [AttributedString], source: String) {
            self.parts = parts
            if parts.count > 1, source.utf8.contains(33) {
                for (i, part) in parts.enumerated() where part.runs.contains(where: { $0.imageURL != nil }) {
                    images[i] = GitHubImagePart.split(part)
                }
            }
        }
    }

    /// One row of the rows a block of an answer becomes: what its id ends
    /// with, and the space above it when that is not the block's own.
    private struct Piece {
        var suffix = ""
        var content: Content
        var gap: CGFloat?
    }

    /// A block of an answer as the rows it takes. Most take one. A
    /// paragraph of a page or more, a long list and a long table are
    /// several, so that no row of the feed is screens tall.
    private static func pieces(of part: MarkdownBlock) -> [Piece] {
        if case let .paragraph(whole) = part, mayBeLong(whole) {
            // parts that follow each other like lines of one paragraph.
            let cached = cachedParts(of: whole)
            let some = cached.parts
            if some.count > 1 {
                return some.enumerated().map { j, piece in
                    Piece(
                        suffix: "-\(j)",
                        content: cached.images[j].map(Content.imageText) ?? .text(piece),
                        gap: j == 0 ? nil : 0
                    )
                }
            }
        }
        return markdownRows(of: part).map { Piece(suffix: $0.suffix, content: .prose($0.block), gap: $0.gap) }
    }

    struct MarkdownRow: Sendable {
        let block: MarkdownBlock
        var suffix = ""
        var gap: CGFloat?
    }

    /// Bounded lists and tables for both the feed and the plan reader.
    /// Keep whole selectable paragraphs intact in the plan reader.
    nonisolated static func markdownRows(of part: MarkdownBlock) -> [MarkdownRow] {
        switch part {
        case let .list(items) where items.count > listItems:
            // each part as far from the last as one item is from the next.
            return stride(from: 0, to: items.count, by: listItems).map { start in
                let some = Array(items[start ..< min(start + listItems, items.count)])
                return MarkdownRow(block: .list(some), suffix: "-\(start)", gap: start == 0 ? nil : Space.item)
            }
        case let .table(header, rows, _, plan) where rows.count > tableRows:
            // every part with the whole table's plan: one layout for all.
            return stride(from: 0, to: rows.count, by: tableRows).map { start in
                let some = Array(rows[start ..< min(start + tableRows, rows.count)])
                let part = MarkdownBlock.table(header: header, rows: some, first: start == 0, plan: plan)
                return MarkdownRow(block: part, suffix: "-\(start)", gap: start == 0 ? nil : Space.block)
            }
        default:
            break
        }
        return [MarkdownRow(block: part)]
    }

    /// The rows of `blocks`, in order. The parse of an answer is cached,
    /// so this costs a lookup per answer once each was parsed.
    static func lines(of blocks: [FeedBlock]) -> [FeedLine] {
        var out: [FeedLine] = []
        out.reserveCapacity(blocks.count)
        append(blocks, from: 0, to: &out)
        return out
    }

    /// Adds the lines of `blocks[start...]` to `out`, which holds the
    /// lines of the blocks before them.
    /// `reached` is told each block's place and the lines made before it.
    fileprivate static func append(
        _ blocks: [FeedBlock], from start: Int, to out: inout [FeedLine],
        reached: (Int, [FeedLine]) -> Void = { _, _ in }
    ) {
        var before = out.last.map(Space.kind(of:))
        var answer: Answer?
        // adds a line under what came before it.
        func add(_ id: String, _ content: Content, _ kind: Space.Kind, gap: CGFloat? = nil) {
            out.append(FeedLine(
                id: id, gap: gap ?? Space.between(before, kind), content: content,
                answer: kind == .prose ? answer : nil
            ))
            before = kind
        }
        for n in start ..< blocks.count {
            reached(n, out)
            switch blocks[n] {
            case let .work(id, run):
                let said = said(after: n, in: blocks)
                add(id, .work(run, after: said.text, record: said.record), .aside)
            case let .item(item):
                // a turn that ended well leaves no line of its own: the
                // feed is the words. how long it took goes beside its
                // last line, for whoever draws the feed aside to look.
                // a preamble shows as the label of its run, not twice. its
                // block stays, so the items each block holds still count.
                if item.isPreamble || mark(item, on: &out) {
                    continue
                }
                guard case let .assistant(text) = item.kind else {
                    add(item.id, .item(item), Space.kind(of: item))
                    if case .user = item.kind {
                        out[out.count - 1].stamp = stamp(nil, at: item.time)
                    }
                    continue
                }
                answer = Answer(id: item.id, text: text, seq: item.seq)
                for (i, part) in MarkdownBlock.cached(text).enumerated() {
                    // a block that is one row keeps the id it always had.
                    for piece in pieces(of: part) {
                        add("\(item.id)-\(i)" + piece.suffix, piece.content, .prose, gap: piece.gap)
                    }
                }
            }
        }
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
        case .tool, .question, .asyncQuestion: .card
        case .turnEnd: .turnEnd
        case .notice, .milestone, .thinking: .aside
        // a room's lines keep close, as talk does.
        case .spoken: .prose
        }
    }

    /// The kind of a line, to space what follows the feed's last line.
    static func kind(of line: FeedLine) -> Kind {
        switch line.content {
        case let .item(item): kind(of: item)
        case .prose, .text, .imageText: .prose
        case .work: .aside
        }
    }
}

/// The view of one line: always one view, whatever the line.
struct FeedLineRow: View {
    let line: FeedLine
    let model: SessionModel
    @Environment(\.forwardAnswer) private var forward
    @Environment(\.readWhole) private var read
    @Environment(\.forkFrom) private var fork

    var body: some View {
        Group {
            switch line.content {
            case let .item(item):
                FeedRow(item: item, model: model)
            case let .prose(block):
                if case let .visual(language, source, offset) = block, let answer = line.answer {
                    VisualPreviewRow(
                        client: model.client, origin: .journal(session: model.id, sequence: answer.seq, offset: offset),
                        language: language, source: source
                    )
                } else {
                    prose(MarkdownText.row(block, workspace: WorkspaceRow(model: model, row: line.id)))
                }
            case let .text(part):
                prose(Text(part))
            case let .imageText(parts):
                prose(WorkspaceRow(model: model, row: line.id).images(parts))
            case let .work(run, after, record):
                ToolGroupRow(tools: run.tools, items: run.items, after: after, record: record, scope: model.phraseScope)
            }
        }
        .padding(.top, line.gap)
        .overlay(alignment: .bottomTrailing) { aside }
        // what drawing the feed aside shows is also there for VoiceOver,
        // as more about the line, read on request.
        .accessibilityCustomContent(Text("Time"), Text(line.stamp ?? ""))
    }

    /// A line of an answer. Nothing sits under an answer: what can be done
    /// with it is behind a long press, as in Messages.
    private func prose(_ text: some View) -> some View {
        text
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(.rect)
            .contextMenu {
                if let answer = line.answer {
                    Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = answer.text }
                    if let read {
                        Button("Select Text", systemImage: "selection.pin.in.out") {
                            read(Reading(title: "Answer", text: answer.text))
                        }
                    }
                    if let fork {
                        Button("Fork from Here", systemImage: "arrow.triangle.branch") { fork(answer.seq) }
                    }
                    if let forward {
                        Button("Send to Session…", systemImage: "arrowshape.turn.up.right") {
                            let session = SessionRef(server: model.client.endpoint.baseURL, id: model.id)
                            forward(Forwarded(answer: AnswerRef(session: session, turn: answer.id), text: answer.text))
                        }
                    }
                }
            }
    }

    /// What stands beside the line, off the screen's edge until the feed
    /// is drawn aside; and, for tests, a mark of the turn's end.
    @ViewBuilder
    private var aside: some View {
        if let stamp = line.stamp {
            Text(stamp)
                .font(.caption2)
                .monospacedDigit()
                .foregroundStyle(Theme.inkDim)
                .fixedSize()
                // starts where the row ends, past the page's inset.
                .frame(width: 0, alignment: .leading)
                .offset(x: Space.card + Space.close)
                .accessibilityHidden(true)
        }
        if let turn = line.endsTurn {
            Color.clear
                .frame(width: 1, height: 1)
                .accessibilityElement()
                .accessibilityLabel(line.stamp.map { "Worked for \($0)" } ?? "Turn finished")
                .accessibilityIdentifier("turn-end-\(turn)")
        }
    }
}

/// The room kept under a held message, as a rule on its own: tested apart
/// from the view that measures.
enum HeldPlace {
    /// The least height of the feed's content that puts the held message
    /// `peek` below the top of a feed `visible` tall. Nothing without a
    /// target, or while the only place measured is another message's: a
    /// place measured for one message never sets the room for the next.
    static func floor(
        target: String?,
        measured: (id: String, y: CGFloat)?,
        visible: CGFloat,
        peek: CGFloat
    ) -> CGFloat {
        guard let target, let measured, measured.id == target, visible > 0 else { return 0 }
        return measured.y + visible - peek
    }

    /// A half-point deadband on the held message's place: a measure `y`
    /// is news when it is the first for `target`, or when it lies half a
    /// point or more from `was`, the last one accepted (not the last one
    /// seen, so creeping moves still add up). The floor is made from the
    /// measure, and a floor that changed by a rounding error moved the
    /// row by another, so an exact comparison chased 5203.222222222221
    /// and ...223 for minutes, the main thread at a full core, and Back
    /// could not draw the page under it (#1839).
    static let deadband: CGFloat = 0.5

    static func remeasured(_ was: (id: String, y: CGFloat)?, target: String, y: CGFloat) -> Bool {
        guard let was, was.id == target else { return true }
        return abs(was.y - y) >= deadband
    }

    /// A drag of the feed has ended, as one that puts the keyboard away
    /// does: the reader moved the feed themselves, and the hold gives up
    /// its room. Kept, that room stays under a short reply as a blank
    /// half screen over the composer (#1774). A scroll the app makes,
    /// such as to the end after a send, is not a release.
    static func releases(from old: ScrollPhase, to new: ScrollPhase) -> Bool {
        new == .idle && (old == .interacting || old == .decelerating)
    }

    /// One hold: the message held, and which send of it. A message sent
    /// again keeps its id, so the generation tells the holds apart.
    struct Ticket: Equatable {
        let id: String
        let generation: Int
    }

    /// The hold a drag starting now belongs to: the one in place when the
    /// reader touched the feed, kept until the drag ends.
    static func grabbed(_ held: Ticket?, from old: ScrollPhase, to new: ScrollPhase, was: Ticket?) -> Ticket? {
        new == .interacting && old != .interacting ? held : was
    }

    /// Whether the end of a drag releases `held`: only the hold the drag
    /// began on. A send made during the drag holds its own message, which
    /// that drag's end must not take away.
    static func releases(_ held: Ticket?, grabbed: Ticket?, from old: ScrollPhase, to new: ScrollPhase) -> Bool {
        guard let held, held == grabbed else { return false }
        return releases(from: old, to: new)
    }
}

/// The feed's lines, kept from one event to the next.
///
/// Making them anew for every record walks the whole history: 4 ms for
/// 5,000 records and 16 ms, a frame, for 20,000, on a fast machine. Nearly
/// every record touches the end only. So the lines before the turn that
/// changed are kept, and only the rest are made again.
///
/// What is kept ends at a person's message that follows the session's
/// own output: a boundary nothing later reaches across. A turn's end
/// marks the last output before it, which may lie before the messages
/// queued meanwhile, so the remake starts one boundary earlier than the
/// change.
struct FeedProjection {
    private(set) var lines: [FeedLine] = []
    /// Where a message follows output.
    private(set) var bounds: [Bound] = []

    struct Bound {
        /// The message's block, and its place among the items.
        var block: Int
        var item: Int
        /// The lines before it.
        var lines: Int
        /// The last line of output before it, and that line's marks as
        /// they stood when the message was reached: a turn's end that
        /// comes after the message may mark that line later, and is run
        /// again when the lines are remade from here.
        var output: Int?
        var stamp: String?
        var endsTurn: String?
    }

    /// Projects `blocks`. `touched` is the first item that changed since
    /// the lines were last made (`Transcript.touched`); nil makes them all
    /// anew, as after a reset or a replay.
    mutating func update(_ blocks: [FeedBlock], touched: Int?) {
        var start = 0
        var item = 0
        if let touched {
            // the last boundary at or before the change, and one before it.
            let at = bounds.lastIndex { $0.item <= touched } ?? -1
            if at >= 1 {
                let from = bounds[at - 1]
                (start, item) = (from.block, from.item)
                lines.removeSubrange(from.lines...)
                if let output = from.output {
                    lines[output].stamp = from.stamp
                    lines[output].endsTurn = from.endsTurn
                }
                bounds.removeSubrange((at - 1)...)
            }
        }
        if start == 0 {
            lines = []
            bounds = []
        }
        // the remake starts at the feed's start or at a boundary, which is
        // by its name a message after output: the last kept line may be
        // another message, when a turn's end between them left no line.
        var afterOutput = true
        var found: [Bound] = []
        FeedLine.append(blocks, from: start, to: &lines) { n, made in
            var count = 1
            switch blocks[n] {
            case let .work(_, run):
                count = run.items.count
                afterOutput = true
            case let .item(it):
                if case .user = it.kind {
                    if afterOutput {
                        let output = made.lastIndex { !$0.isMessage }
                        found.append(Bound(
                            block: n, item: item, lines: made.count, output: output,
                            stamp: output.flatMap { made[$0].stamp }, endsTurn: output.flatMap { made[$0].endsTurn }
                        ))
                    }
                    afterOutput = false
                } else {
                    afterOutput = true
                }
            }
            item += count
        }
        bounds += found
    }
}
