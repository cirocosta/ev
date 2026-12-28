public extension LiveRoom {
    enum CaptionRecord: Equatable, Sendable {
        case pending, recorded, missing
    }

    enum HistoryWarning: String, Sendable {
        case missing = "Some Live Voice captions are missing from this conversation."
        case unverified = "ev couldn’t verify that all Live Voice captions were saved."
    }

    /// Final captions stay visible until the feed publishes their rows
    /// or the end of their room, whichever arrives first.
    struct Tail: Equatable, Sendable {
        private static let window = 64
        public private(set) var held: [Finals.Said] = []
        /// The sequence of the latest named voice row installed in the feed.
        public private(set) var shownThrough: UInt64 = 0
        // Keep only keys for evicted previews and missing rows. A late
        // publication can resolve either without retaining the words.
        private var checks: [LineKey: CaptionRecord] = [:]
        private var clipped = false

        public var watching: Bool {
            !held.isEmpty || !checks.isEmpty
        }

        public var warning: HistoryWarning? {
            if checks.values.contains(.missing) {
                return .missing
            }
            return clipped ? .unverified : nil
        }

        public mutating func dismissWarning() {
            checks = checks.filter { $0.value != .missing }
            clipped = false
        }

        public init() {}

        public mutating func hold(_ lines: [Finals.Said], record: (LineKey) -> CaptionRecord) {
            for line in lines {
                switch record(line.key) {
                case .recorded: continue
                case .pending: held.append(line)
                case .missing: remember(line.key, .missing)
                }
            }
            let overflow = held.count - Self.window
            if overflow > 0 {
                for line in held.prefix(overflow) {
                    remember(line.key, .pending)
                }
                held.removeFirst(overflow)
            }
        }

        private mutating func remember(_ key: LineKey, _ state: CaptionRecord) {
            if checks.count < Self.window || checks[key] != nil {
                checks[key] = state
            } else {
                clipped = true
            }
        }

        /// A row replaces a preview in the same publication. A room end
        /// without the row retires the text but leaves a warning.
        public mutating func show(through published: UInt64, record: (LineKey) -> CaptionRecord) {
            shownThrough = published
            for key in checks.keys {
                let state = record(key)
                checks[key] = state == .recorded ? nil : state
            }
            var missing: [LineKey] = []
            held.removeAll { line in
                let state = record(line.key)
                if state == .missing {
                    missing.append(line.key)
                }
                return state != .pending
            }
            for key in missing {
                remember(key, .missing)
            }
        }
    }
}
