public extension LiveRoom {
    /// Final voice captions waiting for their own rows to appear in the
    /// feed. The session keeps them after a room ends.
    struct Tail: Equatable, Sendable {
        public private(set) var held: [Finals.Said] = []
        /// The sequence of the latest named voice row installed in the feed.
        public private(set) var shownThrough: UInt64 = 0

        public init() {}

        public mutating func hold(_ lines: [Finals.Said], named: (LineKey) -> Bool) {
            for line in lines where !named(line.key) {
                held.append(line)
            }
        }

        /// Retires lines in the same update that installs their rows.
        public mutating func show(through published: UInt64, named: (LineKey) -> Bool) {
            shownThrough = published
            held.removeAll { named($0.key) }
        }
    }
}
