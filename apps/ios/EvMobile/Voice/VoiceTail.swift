import EvKit
import SwiftUI

/// Where each part of a conversation by voice is shown. What the voice
/// says belongs to the feed, with everything else the session says; where
/// the composer was, the room keeps only the person's own words and its
/// controls.
extension LiveVoice {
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
              !thread.records(voice: said.voice, utterance: said.line, room: said.room)
        else { return nil }
        return said.voice
    }

    /// The person's own words that the room shows, where the composer
    /// was: what is heard now, else their last line of this conversation.
    /// Never the session's: its answer is a message in the feed.
    nonisolated static func mine(of exchange: [Line], heard: String) -> String? {
        heard.isEmpty ? exchange.last(where: \.mine)?.text : heard
    }
}

/// What the voice of a room says now, at the end of the feed: a spoken
/// line like those the thread records, growing as it is said.
struct VoiceTail: View {
    let model: SessionModel
    let live: LiveVoice

    var body: some View {
        // read with the feed's lines: a line's record changes them, and
        // the thread itself is not observed.
        let before = model.lines.last.map(Space.kind(of:))
        if live.isRoom, let words = LiveVoice.arriving(live.said, in: model.transcript) {
            SpokenRow(line: SpokenItem(mine: false, text: words))
                .padding(.top, Space.between(before, .prose))
                .transition(.opacity)
        }
    }
}
