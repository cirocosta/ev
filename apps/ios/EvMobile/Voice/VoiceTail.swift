import EvKit
import SwiftUI

/// Where each part of a conversation by voice is shown. What the voice
/// says belongs to the feed, with everything else the session says; where
/// the composer was, the room keeps only the person's own words and its
/// controls.
extension LiveVoice {
    /// What the room shows of a conversation: the person's last words and,
    /// once it answers, the voice's. Both grow a word at a time.
    struct Turn: Equatable {
        var mine = ""
        var voice = ""
        /// Nothing in it is still being said.
        var settled = true
        /// The name the room gives the voice's line: the thread's record
        /// of it carries the same one.
        var line = ""
        /// Which room of the session's journal said that line, as every
        /// room names its lines from `t1`; 0 when it is not known. At the
        /// earliest: it may be up to `doubt` rooms later.
        var room = 0
        var doubt = 0
        var identity: LiveRoom.Identity?
        /// Where the voice's line stands among the room's finished ones
        /// (see `LiveRoom.Finals`); 0 when it is not known.
        var order = 0

        var isEmpty: Bool {
            mine.isEmpty && voice.isEmpty
        }
    }

    /// The current exchange in a server's transcript window. Lines are
    /// numbered in the order they began (`t1`, `t2`, ...), whatever order
    /// the window lists them in. The voice's line shows only while it is
    /// the answer to the person's last words: once they speak again, their
    /// new words stand alone.
    nonisolated static func turn(_ window: [LiveRoom.Line]) -> Turn {
        func order(_ line: LiveRoom.Line) -> Int {
            Int(line.id.drop { !$0.isNumber }) ?? 0
        }
        let clean = { (line: LiveRoom.Line?) in line?.text.trimmingCharacters(in: .whitespacesAndNewlines) ?? "" }
        let mine = window.filter(\.mine).max { order($0) < order($1) }
        let voice = window.filter { !$0.mine }.max { order($0) < order($1) }
        let answered = if let mine, let voice {
            order(voice) > order(mine)
        } else {
            voice != nil
        }
        return Turn(
            mine: clean(mine), voice: answered ? clean(voice) : "",
            settled: (mine?.final ?? true) && (!answered || (voice?.final ?? true)),
            line: answered ? voice?.id ?? "" : ""
        )
    }

    /// What the voice of a room is saying that the rows on screen do not
    /// have yet: the feed shows it at its end, as it is said, until the
    /// line's row takes its place. The record of the room that said it:
    /// the thread may still stand in the room before, whose line of the
    /// same name is not this one.
    nonisolated static func arriving(
        _ said: Turn, in shown: LiveRoom.Recorded, named: (LiveRoom.LineKey) -> Bool = { _ in false }
    ) -> String? {
        guard !said.voice.isEmpty else { return nil }
        let published = if let identity = said.identity {
            named(LiveRoom.LineKey(room: identity, id: said.line))
        } else {
            shown.records(utterance: said.line, order: said.order, room: said.room, doubt: said.doubt)
        }
        return published ? nil : said.voice
    }

    enum PreviewID: Hashable {
        case named(LiveRoom.LineKey)
        case legacy(Int, String)

        init(identity: LiveRoom.Identity?, room: Int, line: String) {
            if let identity {
                self = .named(LiveRoom.LineKey(room: identity, id: line))
            } else {
                self = .legacy(room, line)
            }
        }
    }

    /// Everything of the voice the feed shows at its end, oldest first,
    /// by room and line: each finished line the session holds until its
    /// row shows, then the line being said, once.
    nonisolated static func arriving(
        _ said: Turn, tail: LiveRoom.Tail, named: (LiveRoom.LineKey) -> Bool = { _ in false }
    ) -> [(id: PreviewID, text: String)] {
        var lines = tail.held.map { line in
            (id: PreviewID(identity: line.identity, room: line.room, line: line.id), text: line.text)
        }
        let id = PreviewID(identity: said.identity, room: said.room, line: said.line)
        if !lines.contains(where: { $0.id == id }), let now = arriving(said, in: tail.shown, named: named) {
            lines.append((id: id, text: now))
        }
        return lines
    }

    /// The person's words while they are said, for the feed's end: shown
    /// as they grow until the voice answers, or until the row that
    /// records them shows (`recorded`, the feed's last words of theirs),
    /// so the bubble hands over to its row without a gap.
    nonisolated static func speaking(_ said: Turn, recorded: String?) -> String? {
        guard said.voice.isEmpty, !said.mine.isEmpty, said.mine != recorded else { return nil }
        return said.mine
    }

    /// The person's own words that the room shows, where the composer
    /// was: what is heard now, else their last line of this conversation.
    /// Never the session's: its answer is a message in the feed.
    nonisolated static func mine(of exchange: [Line], heard: String) -> String? {
        heard.isEmpty ? exchange.last(where: \.mine)?.text : heard
    }
}

/// What a room says that the rows do not have yet, at the end of the
/// feed: the voice's lines like those the thread records, the last growing
/// as it is said, and the person's words as they say them. A finished line
/// stays after its room ends, until its row shows.
struct VoiceTail: View {
    let model: SessionModel
    let live: LiveVoice

    var body: some View {
        let before = model.lines.last.map(Space.kind(of:))
        let lines = LiveVoice.arriving(live.said, tail: model.spoken, named: model.showsSpokenRow)
        ForEach(lines, id: \.id) { line in
            SpokenRow(line: SpokenItem(mine: false, text: line.text))
                .padding(.top, Space.between(line.id == lines.first?.id ? before : .prose, .prose))
                .transition(.opacity)
        }
        // the person's words as they say them, in the bubble their row
        // will show them in.
        if let words = LiveVoice.speaking(live.said, recorded: recordedMine) {
            SpokenRow(line: SpokenItem(mine: true, text: words))
                .padding(.top, Space.between(lines.isEmpty ? before : .prose, .prose))
                .transition(.opacity)
        }
    }

    /// The person's last spoken words among the feed's last rows: a room's
    /// line is recorded near the end, so a short look back is enough.
    private var recordedMine: String? {
        for line in model.lines.suffix(12).reversed() {
            if case let .item(item) = line.content, case let .spoken(said) = item.kind, said.mine {
                return said.text
            }
        }
        return nil
    }
}
