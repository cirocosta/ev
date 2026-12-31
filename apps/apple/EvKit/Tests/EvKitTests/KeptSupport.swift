@testable import EvKit
import Foundation

/// What tests read of a kept log, whole: its records, the last of them,
/// and which file they are the start of. Collected through the read the
/// app ships, `open` then `next`, at the follower's own slice limits, so
/// the generation and repair cases run the bounded path (#1903).
struct Kept {
    var lines: [EventLog.Lines] = []
    var cursor: UInt64
    var generation: UInt64
    /// The life of the journal the records were read from, when the
    /// server named it and the file is still the one it was named for.
    var lineage: String?
    /// How many lines were decoded to give this, and how many bytes
    /// were passed over undecoded.
    var decoded = 0, passed = 0

    var events: [Event] {
        lines.flatMap { $0.events(0 ..< $0.count) }
    }

    var count: Int {
        lines.reduce(0) { $0 + $1.count }
    }
}

extension EventLog {
    func kept(_ key: String, after: UInt64 = 0) -> Kept {
        var reading = open(key, after: after)
        var slices: [Lines] = []
        while !reading.done {
            slices.append(next(key, &reading, records: EvClient.keptSlice, bytes: EvClient.keptBytes))
        }
        return Kept(
            lines: slices, cursor: reading.cursor, generation: reading.generation,
            lineage: reading.cursor > 0 ? reading.lineage : nil, decoded: reading.decoded, passed: reading.passed
        )
    }
}
