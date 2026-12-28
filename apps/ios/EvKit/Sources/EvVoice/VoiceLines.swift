import EvKit
import Foundation

/// Where each part of a conversation by voice is shown. What the voice
/// says belongs to the feed, with everything else the session says; where
/// the composer was, the room keeps only the person's own words and its
/// controls.
public extension VoiceCall {
    /// What the room shows of a conversation: the person's last words and,
    /// once it answers, the voice's. Both grow a word at a time.
    struct Turn: Equatable, Sendable {
        public var mine = ""
        public var voice = ""
        /// Nothing in it is still being said.
        public var settled = true
        /// The name the room gives the voice's line: the thread's record
        /// of it carries the same one.
        public var line = ""
        public var identity: LiveRoom.Identity?
        /// The name the room gives the person's line; the thread's record
        /// of it carries the same one.
        public var mineLine = ""
        /// The person's line is final: the server will journal it.
        public var mineFinal = false
        /// The person's finished lines in the room's window, named, oldest
        /// first: an older one can finish while a newer one is being said.
        public var mineFinals: [Spoken] = []

        public init(
            mine: String = "", voice: String = "", settled: Bool = true,
            line: String = "", identity: LiveRoom.Identity? = nil,
            mineLine: String = "", mineFinal: Bool = false, mineFinals: [Spoken] = []
        ) {
            self.mine = mine
            self.voice = voice
            self.settled = settled
            self.line = line
            self.identity = identity
            self.mineLine = mineLine
            self.mineFinal = mineFinal
            self.mineFinals = mineFinals
        }

        public var isEmpty: Bool {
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
    static var linger: TimeInterval {
        5
    }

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
        var lines = tail.held.filter { !$0.mine }.map { (id: $0.key, text: $0.text) }
        if let identity = said.identity, !said.line.isEmpty, !said.voice.isEmpty {
            let key = LiveRoom.LineKey(room: identity, id: said.line)
            if !lines.contains(where: { $0.id == key }), !named(key) {
                lines.append((id: key, text: said.voice))
            }
        }
        return lines
    }

    nonisolated static func speaking(
        tail: LiveRoom.Tail, said: Turn, named: (LiveRoom.LineKey) -> Bool
    ) -> [Spoken] {
        let mine = tail.held.filter(\.mine).map { Spoken(key: $0.key, text: $0.text) }
        return speaking(held: mine, said: said, named: named)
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
        public let key: LiveRoom.LineKey
        public var text: String
    }
}
