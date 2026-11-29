import Foundation

public extension EventLog {
    /// What a read of a log gave: its records, the last of them, and which
    /// file they are the start of, to add to that file and no other.
    ///
    /// The records come as their lines, checked but not decoded: a long
    /// log is decoded a slice at a time by whoever hands it over, so it
    /// is never held whole as events (#1903).
    struct Kept: Sendable {
        /// The records' lines, after the seq asked for.
        public var lines: Lines = .init()
        public var cursor: UInt64
        public var generation: UInt64
        /// The life of the journal the records were read from, when the
        /// server named it and the file is still the one it was named for.
        public var lineage: String?
        /// How many lines were decoded to give this, and how many bytes
        /// were passed over undecoded, for tests.
        var decoded = 0, passed = 0

        /// Every record, decoded at once: for a short log, or a test.
        public var events: [Event] {
            lines.events(0 ..< lines.count)
        }
    }

    /// Kept lines, a copy of their bytes with where each line is, which a
    /// change to the file after the read cannot touch.
    struct Lines: Sendable {
        var data = Data()
        var ranges: [Range<Int>] = []
        /// Where the first line starts in the file: a line that turns out
        /// not to decode is where the file is cut back to (#1903).
        var start = 0

        public var count: Int {
            ranges.count
        }

        /// Where line `index` starts in the file.
        func offset(of index: Int) -> Int {
            start + ranges[index].lowerBound
        }

        /// The records of lines `slice`, decoded; it stops before a line
        /// that does not decode, which the read's check makes rare.
        public func events(_ slice: Range<Int>) -> [Event] {
            let decoder = JSONDecoder()
            var events: [Event] = []
            events.reserveCapacity(slice.count)
            for range in ranges[slice] {
                guard let event = try? decoder.decode(Event.self, from: data[range]) else { break }
                events.append(event)
            }
            return events
        }
    }
}
