import EvKit

extension EventLog {
    /// The last record a kept log holds and its generation, read through
    /// the bounded read the app ships, as the EvKit tests' `kept` does.
    func kept(_ key: String) -> (cursor: UInt64, generation: UInt64) {
        var reading = open(key)
        while !reading.done {
            _ = next(key, &reading, records: 128, bytes: 64 << 10)
        }
        return (reading.cursor, reading.generation)
    }
}
