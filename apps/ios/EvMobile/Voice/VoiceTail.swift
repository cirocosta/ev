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
        /// room names its lines from `t1`; 0 when it is not known.
        var room = 0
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

    /// What the voice of a room is saying that the thread does not have
    /// yet: the feed shows it at its end, as it is said, until the line's
    /// record takes its place. The record of the room that said it: the
    /// thread may still stand in the room before, whose line of the same
    /// name is not this one.
    nonisolated static func arriving(_ said: Turn, in thread: Transcript) -> String? {
        guard !said.voice.isEmpty,
              !thread.records(utterance: said.line, order: said.order, room: said.room)
        else { return nil }
        return said.voice
    }

    /// Everything of the room's voice the feed shows at its end, oldest
    /// first, by line: each finished line held for its record, then the
    /// line being said, once. A line the thread has is its own row.
    nonisolated static func arriving(
        _ said: Turn, held: [LiveRoom.Finals.Said], in thread: Transcript
    ) -> [(id: String, text: String)] {
        var lines = held.filter { !thread.records(utterance: $0.id, order: $0.order, room: $0.room) }
            .map { (id: $0.id, text: $0.text) }
        if !held.contains(where: { $0.id == said.line }), let now = arriving(said, in: thread) {
            lines.append((id: said.line, text: now))
        }
        return lines
    }

    /// The person's own words that the room shows, where the composer
    /// was: what is heard now, else their last line of this conversation.
    /// Never the session's: its answer is a message in the feed.
    nonisolated static func mine(of exchange: [Line], heard: String) -> String? {
        heard.isEmpty ? exchange.last(where: \.mine)?.text : heard
    }
}

/// What the voice of a room says that the thread does not have yet, at
/// the end of the feed: spoken lines like those the thread records, the
/// last growing as it is said.
struct VoiceTail: View {
    let model: SessionModel
    let live: LiveVoice

    var body: some View {
        // read with the feed's lines: a line's record changes them, and
        // the thread itself is not observed.
        let before = model.lines.last.map(Space.kind(of:))
        if live.isRoom {
            let lines = LiveVoice.arriving(live.said, held: live.held, in: model.transcript)
            ForEach(lines, id: \.id) { line in
                SpokenRow(line: SpokenItem(mine: false, text: line.text))
                    .padding(.top, Space.between(line.id == lines.first?.id ? before : .prose, .prose))
                    .transition(.opacity)
            }
        }
    }
}
