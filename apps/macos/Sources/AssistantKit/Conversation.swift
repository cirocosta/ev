import EvKit
import Foundation

/// One message block or one collapsed run of calls and public summaries.
package final class ChatRow: Identifiable, Sendable {
    package struct Key: Hashable, Sendable {
        package let message: String
        let part: Int
    }

    let index: Int
    package let id: Key
    package let item: FeedItem
    package let date: Date?
    package let block: MarkdownBlock?
    package let run: ActivityRun?
    package var first: Bool {
        id.part == 0
    }

    package let last: Bool

    init(index: Int, item: FeedItem, run: ActivityRun) {
        self.index = index
        id = Key(message: item.id, part: 0)
        // The window needs the identity and date, never the call payload.
        self.item = FeedItem(id: item.id, seq: item.seq, time: item.time, kind: .notice(run.title))
        date = EvTime.parse(item.time)
        self.run = run
        block = nil
        last = true
    }

    private init(index: Int, item: FeedItem, date: Date?, blocks: [MarkdownBlock], part: Int) {
        run = nil
        self.index = index
        id = Key(message: item.id, part: part)
        self.item = item
        self.date = date
        block = blocks.isEmpty ? nil : blocks[part]
        last = part + 1 >= blocks.count
    }

    /// Anchor long replies by block. One message can span many screens.
    static func append(_ item: FeedItem, index: Int, to rows: inout [ChatRow]) {
        let blocks: [MarkdownBlock]
        switch item.kind {
        case .thinking, .tool: return
        case let .turnEnd(summary) where summary.end.status == "done" && summary.editedFiles == 0: return
        case let .assistant(text):
            guard !item.isPreamble else { return }
            blocks = MarkdownBlock.cached(text)
        default: blocks = []
        }
        let date = EvTime.parse(item.time)
        for part in 0 ..< max(1, blocks.count) {
            rows.append(Self(index: index, item: item, date: date, blocks: blocks, part: part))
        }
    }
}

/// A blank line can finish a paragraph, but not an open code fence.
/// Use the same parser for the live reply and the saved message.
package final class LiveReply: Sendable {
    package let blocks: [MarkdownBlock]
    private let settled: Int
    package let generation: Int

    init(_ stream: Streamed, parser: inout GrowingMarkdown) {
        generation = stream.generation
        (blocks, settled) = parser.blocks(of: stream.text, stream: generation)
    }

    func unchanged(from previous: LiveReply) -> Int {
        if self === previous {
            return blocks.count
        }
        guard generation == previous.generation else { return 0 }
        // Even a complete last block loses its rounded corners on append.
        return min(previous.settled, max(0, previous.blocks.count - 1))
    }
}

/// Each snapshot stands alone. Skipping an intermediate redraw cannot
/// lose a record, drop a delta or apply an update to another chapter.
package struct Conversation: Sendable {
    package let target: Target
    package let lineage: String
    package let cursor: UInt64
    package let rows: [ChatRow]
    let voiceKeys: Dictionary<LiveRoom.LineKey, Int>.Keys
    let endedRooms: Dictionary<LiveRoom.Identity, UInt64>.Keys

    package func caption(_ line: LiveRoom.LineKey) -> LiveRoom.CaptionRecord {
        if voiceKeys.contains(line) {
            return .recorded
        }
        return endedRooms.contains(line.room) ? .missing : .pending
    }

    package let reply: LiveReply?
    package var parts: Int {
        rows.count + (reply?.blocks.count ?? 0)
    }

    package let question: Question?
    package let cards: [AsyncQuestionItem]
    package let turn: String?
    package let endedTurns: Int
    package let settings: ModelSelection
    package let activity: String
    package let controller: String
    package let planning: Bool
    package let waiting: Int
    package let children: [LinkedChild]
    package let hasUnfinishedChildren: Bool
    package let reports: [String: String]
    package let goal: Goal?
    package let checklist: Checklist?
    package let closed: Bool
    package var cwd = ""

    /// The journal replaces a suffix of immutable rows. The window can
    /// skip snapshots, and delivery changes a row without changing its ID.
    package func unchangedRows(from previous: Conversation) -> Int {
        var count = min(rows.count, previous.rows.count)
        while count > 0, rows[count - 1] !== previous.rows[count - 1] {
            count -= 1
        }
        if count == rows.count, count == previous.rows.count, let reply, let old = previous.reply {
            count += reply.unchanged(from: old)
        }
        return count
    }
}

enum StreamEnd: Error {
    case closed, reset
}

/// Owned by one follower. Keeps partial lines between HTTP chunks and
/// complete records between connections. Never publishes half a replay.
struct Journal {
    let target: Target
    let header: ChapterHeader?
    private var partial = Data()
    private(set) var lineage: String?
    private(set) var live = false
    private var closed = false
    private var transcript = Transcript()
    private var settings = ModelSelection(choice: ModelChoice(provider: "", model: ""), effort: "")
    private var parser = GrowingMarkdown()
    private var reply: LiveReply?
    private var textChanged = false
    private var firstChange: Int?
    private var turnStart: UInt64?
    private var rows: [ChatRow] = []
    private var reports: [String: String] = [:]
    private var decoder = JSONDecoder()

    init(domain: DaemonInfo.Owner, chapter: Chapter) {
        target = Target(domain: domain, chapter: chapter)
        header = chapter.header
    }

    var cursor: UInt64 {
        transcript.cursor
    }

    mutating func reconnect() -> UInt64 {
        partial.removeAll()
        live = false
        return cursor
    }

    mutating func receive(lineage name: String, bytes: Data) throws -> Conversation? {
        guard !name.isEmpty else { throw DaemonError.invalid("Missing stream lineage.") }
        if let lineage, lineage != name {
            throw StreamEnd.reset
        }
        lineage = name
        var changed = false
        var start = bytes.startIndex
        while start < bytes.endIndex {
            let newline = bytes[start...].firstIndex(of: 10)
            let end = newline ?? bytes.endIndex
            guard partial.count + (end - start) <= 32 << 20 else {
                throw DaemonError.invalid("A session record exceeds 32 MiB.")
            }
            partial.append(bytes[start ..< end])
            guard let newline else { break }
            if !partial.isEmpty {
                let line = partial
                partial = Data()
                if try apply(line) {
                    changed = true
                }
                if closed {
                    break
                }
            }
            start = newline + 1
        }
        guard changed, live || closed else { return nil }
        updateRows()
        updateReply()
        return snapshot
    }

    private mutating func updateReply() {
        guard textChanged else { return }
        textChanged = false
        if transcript.streamed.isEmpty {
            reply = nil
            parser = GrowingMarkdown()
        } else {
            reply = LiveReply(transcript.streamed, parser: &parser)
        }
    }

    private mutating func updateRows() {
        // Delivery and card answers can change an earlier item. Only
        // the prefix before the earliest change is stable.
        guard var start = firstChange else { return }
        // A new call can extend the previous run. An earlier paragraph
        // can also become its preamble after reasoning was recorded.
        if start < transcript.items.count, transcript.items[start].belongsToRun {
            while start > 0, transcript.items[start - 1].belongsToRun {
                start -= 1
            }
        }
        while let last = rows.last, last.index >= start {
            rows.removeLast()
        }
        var index = start
        for block in transcript.blocks(from: start) {
            switch block {
            case let .item(item):
                ChatRow.append(item, index: index, to: &rows)
                index += 1
            case let .work(_, run):
                // A late preamble changes the first item. Keep the
                // disclosure keyed to the first call or summary.
                if let first = run.items.first(where: { !$0.isPreamble }) {
                    let active = turnStart.map { first.seq >= $0 } ?? false
                    rows.append(ChatRow(index: index, item: first, run: ActivityRun(run, live: active)))
                }
                index += run.items.count
            }
        }
        firstChange = nil
    }

    var snapshot: Conversation? {
        guard let lineage, live || closed else { return nil }
        return Conversation(
            target: target, lineage: lineage, cursor: cursor, rows: rows,
            voiceKeys: transcript.voiceKeys, endedRooms: transcript.endedVoiceRooms, reply: reply,
            question: transcript.pendingQuestion,
            cards: transcript.cards.waiting.compactMap { transcript.cards.card($0, in: transcript.items) },
            turn: transcript.runningTurn, endedTurns: transcript.endedTurns, settings: settings,
            activity: transcript.activity, controller: transcript.controller, planning: transcript.planningSelected,
            waiting: transcript.waiting, children: transcript.linked.rows,
            hasUnfinishedChildren: transcript.linked.hasUnfinished, reports: reports,
            goal: transcript.goal, checklist: transcript.checklist, closed: closed, cwd: transcript.cwd,
        )
    }

    private func reportText(_ line: Data) -> String? {
        struct Report: Decodable {
            struct Update: Decodable { let text: String }
            let delegation: Update
        }
        guard let text = try? decoder.decode(Report.self, from: line).delegation.text, !text.isEmpty else { return nil }
        return text
    }

    private mutating func start(_ event: Event, line: Data) throws {
        struct First: Decodable {
            enum Key: CodingKey { case settings }
            struct Session: Decodable {
                let assistant: ChapterHeader?
                let settings: SettingsChange?

                init(from decoder: Decoder) throws {
                    assistant = try ChapterHeader.read(from: decoder)
                    settings = try decoder.container(keyedBy: Key.self).decodeIfPresent(
                        SettingsChange.self,
                        forKey: .settings,
                    )
                }
            }

            let session: Session
        }
        let session = try decoder.decode(First.self, from: line).session
        guard case let .session(start) = event.payload, start.id == target.session,
              start.incarnation == target.incarnation, session.assistant == header
        else { throw DaemonError.invalid("The selected conversation changed.") }
        if let initial = session.settings {
            configure(initial)
        }
    }

    /// Settings records are patches. Empty fields keep their previous values.
    private mutating func configure(_ change: SettingsChange) {
        if !change.provider.isEmpty {
            settings.choice.provider = change.provider
        }
        if !change.model.isEmpty {
            settings.choice.model = change.model
        }
        if !change.effort.isEmpty {
            settings.effort = change.effort
        }
    }

    private mutating func apply(_ line: Data) throws -> Bool {
        let event = try decoder.decode(Event.self, from: line)
        if event.seq > 0 {
            if !live, event.seq <= cursor {
                return false
            }
            guard event.seq == cursor + 1 else { throw StreamEnd.reset }
            if cursor == 0 {
                try start(event, line: line)
            } else if case let .settings(change) = event.payload {
                configure(change)
            } else if event.type == "session" || event.type == "live" {
                throw DaemonError.invalid("Unexpected session record.")
            }
            closed = event.type == "close"
        } else {
            switch event.payload {
            case .live:
                struct Boundary: Decodable {
                    struct State: Decodable { let lineage: String }
                    let live: State
                }
                guard cursor > 0, try decoder.decode(Boundary.self, from: line).live.lineage == lineage else {
                    throw StreamEnd.reset
                }
                live = true
            case .text, .status, .control:
                guard live else { return false }
            case .ping, .other: return false
            default: throw DaemonError.invalid("Missing session sequence.")
            }
        }
        let changes = transcript.apply(event)
        updateTurn(event)
        textChanged = textChanged || changes.contains(.text)
        // EvKit tracks membership and status. Read the extra text only
        // when that fold accepted this update, including an empty one
        // that clears a previous connection error.
        if case let .delegation(change) = event.payload, change.action == "update",
           let id = change.child, transcript.linked.revision == event.seq
        {
            reports[id] = reportText(line)
        }
        if let index = transcript.touched {
            firstChange = min(firstChange ?? index, index)
        }
        return true
    }

    private mutating func updateTurn(_ event: Event) {
        if case .turnStart = event.payload {
            turnStart = event.seq
        }
        if let start = turnStart, transcript.runningTurn == nil || closed {
            // Abandoned calls have no result to touch their rows.
            for row in rows.reversed() {
                if row.item.seq < start {
                    break
                }
                if row.run?.unfinished == true {
                    firstChange = min(firstChange ?? row.index, row.index)
                }
            }
            turnStart = nil
        }
    }
}
