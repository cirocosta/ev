import EvKit
import SwiftUI

/// Where each part of a conversation by voice is shown. What the voice
/// says belongs to the feed, with everything else the session says; where
/// the composer was, the room keeps only the person's own words and its
/// controls.
extension LiveVoice {
    /// What the voice of a room is saying that the thread does not have
    /// yet: the feed shows it at its end, as it is said, until the line's
    /// record takes its place.
    nonisolated static func arriving(_ said: Turn, in thread: Transcript) -> String? {
        guard !said.voice.isEmpty, !thread.records(voice: said.voice, utterance: said.line) else { return nil }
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
