import Foundation

public extension LiveRoom {
    /// What a thread holds of its rooms' voices: what `records` asks.
    /// Kept apart from the thread so that the rows on screen can be asked
    /// as well as the thread as it is folded, which runs ahead of them
    /// while a replay is held back.
    struct Recorded: Equatable, Sendable {
        /// How many live rooms the thread shows the start of.
        public private(set) var rooms = 0
        /// The names of the open room's lines.
        private var names: Set<String> = []
        /// How many lines the open room's voice said.
        private var voiced = 0
        private var lines: Set<LineKey> = []

        public init() {}

        /// A room starts: a line's name is its room's.
        mutating func opened() {
            (rooms, names, voiced) = (rooms + 1, [], 0)
        }

        mutating func said(_ name: String, mine: Bool, identity: Identity?) {
            if let identity {
                if !name.isEmpty {
                    lines.insert(LineKey(room: identity, id: name))
                }
                return
            }
            if !name.isEmpty {
                names.insert(name)
            }
            if !mine {
                voiced += 1
            }
        }

        /// Whether the thread has the line the open room's voice is
        /// saying: then its row is the line, and a preview of it would say
        /// it twice. By the line's name where the server names lines.
        /// Where it names none, by `order`, the line's place among the
        /// voice's finished lines of the room (see `LiveRoom.Finals`): the
        /// journal records each as it finishes, so the n-th is there once
        /// n are. Never by its words: two lines can say the same.
        ///
        /// `room` says which room of the journal said the line (see
        /// `LiveRoom.Opening`), as every room names its lines from `t1`:
        /// the line is looked for only once the thread has come to that
        /// room. Before that, a line of the same name is another room's;
        /// after it, the room's lines are all there. 0 is the room the
        /// thread stands in, whichever it is.
        ///
        /// A room the phone could not place exactly may be any of `room`
        /// to `room + doubt`. Its lines are all there once the thread is
        /// past the last of those; they are looked for in the last only,
        /// as one room is held at a time: before it, the room the thread
        /// stands in may be another's, and no line of the same name or
        /// place proves otherwise. Shown twice is better than lost.
        public func records(
            utterance id: String, order: Int, room: Int = 0, doubt: Int = 0, identity: Identity? = nil
        ) -> Bool {
            if let identity {
                return lines.contains(LineKey(room: identity, id: id))
            }
            if room > 0, room + doubt != rooms {
                return room + doubt < rooms
            }
            guard names.isEmpty else { return names.contains(id) }
            return order > 0 && order <= voiced
        }
    }

    /// The voice's finished lines that the feed shows at its end, and
    /// what the rows on screen hold of the thread's voices. A line is
    /// held until rows that have its record are shown, and leaves in the
    /// same change that shows them: folded into the thread is not shown,
    /// and an ended room still said it. The session keeps this, not the
    /// room, so a room that ends does not take its lines with it.
    struct Tail: Equatable, Sendable {
        public private(set) var held: [Finals.Said] = []
        /// The thread's voices as the rows on screen were made from.
        public private(set) var shown = Recorded()

        public init() {}

        /// The room's voice finished `lines`: held, but for those the rows
        /// on screen already have.
        public mutating func hold(_ lines: [Finals.Said]) {
            held += lines.filter { !shown.records($0) }
        }

        /// Rows were made from a thread whose voices stand at `recorded`:
        /// the lines they now have leave.
        public mutating func show(_ recorded: Recorded) {
            shown = recorded
            held.removeAll { recorded.records($0) }
        }
    }
}

extension LiveRoom.Recorded {
    func records(_ said: LiveRoom.Finals.Said) -> Bool {
        records(utterance: said.id, order: said.order, room: said.room, doubt: said.doubt, identity: said.identity)
    }
}
