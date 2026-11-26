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
        var identity: LiveRoom.Identity?
        /// The name the room gives the person's line; the thread's record
        /// of it carries the same one.
        var mineLine = ""
        /// The person's line is final: the server will journal it.
        var mineFinal = false
        /// The person's finished lines in the room's window, named, oldest
        /// first: an older one can finish while a newer one is being said.
        var mineFinals: [Spoken] = []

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
        let clean = { (line: LiveRoom.Line?) in line?.text.trimmingCharacters(in: .whitespacesAndNewlines) ?? "" }
        var latestMine: (line: LiveRoom.Line, order: Int)?
        var latestVoice: (line: LiveRoom.Line, order: Int)?
        for line in window {
            let candidate = (line: line, order: order(line))
            if line.mine {
                if candidate.order > (latestMine?.order ?? .min) {
                    latestMine = candidate
                }
            } else if candidate.order > (latestVoice?.order ?? .min) {
                latestVoice = candidate
            }
        }
        let mine = latestMine?.line
        let voice = latestVoice?.line
        let answered = if let latestMine, let latestVoice {
            latestVoice.order > latestMine.order
        } else {
            voice != nil
        }
        return Turn(
            mine: clean(mine), voice: answered ? clean(voice) : "",
            settled: (mine?.final ?? true) && (!answered || (voice?.final ?? true)),
            line: answered ? voice?.id ?? "" : "",
            mineLine: mine?.id ?? "",
            mineFinal: mine?.final ?? false
        )
    }

    /// How long a finished exchange stays in the room before the thread
    /// alone holds it.
    static let linger: TimeInterval = 5

    /// The person's finished lines in a window, oldest first, named by
    /// their room; none in a room that does not name its lines.
    nonisolated static func finals(_ window: [LiveRoom.Line], identity: LiveRoom.Identity?) -> [Spoken] {
        guard let identity else { return [] }
        return window
            .filter { $0.mine && $0.final && !$0.id.isEmpty }
            .sorted { order($0) < order($1) }
            .compactMap { line in
                let text = line.text.trimmingCharacters(in: .whitespacesAndNewlines)
                return text.isEmpty ? nil : Spoken(key: LiveRoom.LineKey(room: identity, id: line.id), text: text)
            }
    }

    /// Where a line began among its room's: `t3` is the third.
    private nonisolated static func order(_ line: LiveRoom.Line) -> Int {
        Int(line.id.drop { !$0.isNumber }) ?? 0
    }

    /// Held and partial voice captions, in the order they appear in the
    /// feed. A partial leaves when its keyed row is installed.
    nonisolated static func arriving(
        _ said: Turn, tail: LiveRoom.Tail, named: (LiveRoom.LineKey) -> Bool
    ) -> [(id: LiveRoom.LineKey, text: String)] {
        var lines = tail.held.map { (id: $0.key, text: $0.text) }
        if let identity = said.identity, !said.line.isEmpty, !said.voice.isEmpty {
            let key = LiveRoom.LineKey(room: identity, id: said.line)
            if !lines.contains(where: { $0.id == key }), !named(key) {
                lines.append((id: key, text: said.voice))
            }
        }
        return lines
    }

    /// The person's finished lines kept for the feed until their rows
    /// publish: a final line is journaled, so it is held by its name in its
    /// room however late its row is, and whatever the voice says meanwhile.
    /// Every final line in the window is taken, not only the newest: an
    /// older line can finish while a newer one is already being said.
    /// A partial is never held: a room that drops before it is final leaves
    /// no row to wait for. At most `backlog` are kept, the newest.
    nonisolated static func holding(
        _ held: [Spoken], said: Turn, named: (LiveRoom.LineKey) -> Bool, backlog: Int = 8
    ) -> [Spoken] {
        var lines = held
        var finished = said.mineFinals
        if said.mineFinal, let line = spoken(said), !finished.contains(where: { $0.key == line.key }) {
            finished.append(line)
        }
        for line in finished {
            if let i = lines.firstIndex(where: { $0.key == line.key }) {
                lines[i].text = line.text
            } else {
                lines.append(line)
            }
        }
        return Array(lines.filter { !named($0.key) }.suffix(backlog))
    }

    /// What the feed's end shows of the person: the held finished lines,
    /// then the line being said, as it grows. The same words said twice are
    /// two lines: they have two names.
    nonisolated static func speaking(
        held: [Spoken], said: Turn, named: (LiveRoom.LineKey) -> Bool
    ) -> [Spoken] {
        var lines = holding(held, said: said, named: named)
        if !said.mineFinal, let line = spoken(said), !named(line.key), !lines.contains(where: { $0.key == line.key }) {
            lines.append(line)
        }
        return lines
    }

    /// The person's current line, named by its room; nil in a room that
    /// does not name its lines.
    private nonisolated static func spoken(_ said: Turn) -> Spoken? {
        guard let identity = said.identity, !said.mineLine.isEmpty, !said.mine.isEmpty else { return nil }
        return Spoken(key: LiveRoom.LineKey(room: identity, id: said.mineLine), text: said.mine)
    }

    /// A line of the person's, named by its room, as the feed shows it.
    struct Spoken: Equatable, Sendable {
        let key: LiveRoom.LineKey
        var text: String
    }
}

/// What a room says that the rows do not have yet, at the end of the
/// feed: the person's words as they say them, then the voice's lines, the
/// last growing as it is said. A finished line stays after its room ends,
/// until its own row shows.
struct VoiceTail: View {
    let model: SessionModel
    let live: LiveVoice
    /// The person's lines whose rows have not published yet.
    @State private var mine: [LiveVoice.Spoken] = []

    var body: some View {
        let before = model.lines.last.map(Space.kind(of:))
        // what the person said comes before what the voice answered.
        let said = LiveVoice.speaking(held: mine, said: live.said, named: model.showsSpokenRow)
        let lines = LiveVoice.arriving(live.said, tail: model.spoken, named: model.showsSpokenRow)
        ForEach(said, id: \.key) { line in
            SpokenRow(line: SpokenItem(mine: true, text: line.text))
                .padding(.top, Space.between(line.key == said.first?.key ? before : .prose, .prose))
                .transition(.opacity)
        }
        ForEach(lines, id: \.id) { line in
            SpokenRow(line: SpokenItem(mine: false, text: line.text))
                .padding(.top, Space.between(line.id == lines.first?.id && said.isEmpty ? before : .prose, .prose))
                .transition(.opacity)
        }
        // the room forgets an exchange a moment after it settles; the
        // person's line stays held here until its own row publishes.
        .onChange(of: live.said) { mine = LiveVoice.holding(mine, said: live.said, named: model.showsSpokenRow) }
        .onChange(of: model.lines.count) { mine = mine.filter { !model.showsSpokenRow($0.key) } }
    }
}
