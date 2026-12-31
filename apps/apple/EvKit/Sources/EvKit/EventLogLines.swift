import Foundation

public extension EventLog {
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
