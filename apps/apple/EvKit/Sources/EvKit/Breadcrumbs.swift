import Foundation

/// The last things an app noted about itself, newest last: a few lines of
/// what was set or evaluated, kept to read beside a trace when something
/// went wrong. Bounded, so noting forever costs a fixed amount of memory,
/// and plain values only: taking the lines to write them out is a copy,
/// made quickly, and the text of a report is put together after.
public struct Breadcrumbs: Sendable {
    /// The most lines kept.
    public let limit: Int
    /// The lines noted since the start, kept or not.
    public private(set) var total = 0
    private var lines: [String] = []

    public init(limit: Int = 80) {
        self.limit = max(1, limit)
    }

    public mutating func note(_ line: String) {
        total += 1
        lines.append("#\(total) \(line)")
        // dropped by halves, so most notes cost one append.
        if lines.count > limit {
            lines.removeFirst(lines.count - limit / 2)
        }
    }

    /// The newest `count` lines, oldest first.
    public func last(_ count: Int) -> [String] {
        Array(lines.suffix(count))
    }

    /// A report of the newest `count` lines under a heading.
    public static func report(_ heading: String, lines: [String], total: Int) -> String {
        "\(heading)\nLAST NOTES (\(total) in all):\n" + lines.joined(separator: "\n") + "\n\n"
    }
}
