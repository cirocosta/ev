import CryptoKit
import Foundation
import os

/// The records of sessions this device has already read, kept on disk, so
/// that opening a session again asks its server only for what is new. A
/// long session's log is megabytes, and reading all of it over a slow link
/// each time it is opened is the wait a person sees before its feed.
///
/// One file per session of a server: its records as the server sent them,
/// one a line, in order. It is a cache: the server's log is the truth, a
/// file may be deleted at any time, and one that cannot be read is cut
/// back to the part that can.
///
/// A file is only ever the start of its server's log: the record with seq
/// 1, then each record one after the last, as the journal numbers them. A
/// follower resumes from the end of the file, so a file that held only
/// later records would leave the ones before them unasked for.
public final class EventLog: Sendable {
    /// The log in the app's caches, which the system may empty and no
    /// backup holds.
    public static let standard: EventLog? = FileManager.default
        .urls(for: .cachesDirectory, in: .userDomainMask).first
        .map { EventLog(directory: $0.appending(path: "session-logs")) }

    /// A log not opened in this long is deleted.
    static let unusedFor: TimeInterval = 14 * 24 * 3600

    /// Past this many bytes, the logs opened longest ago are deleted.
    let limit: Int
    /// The logs are looked over for room again each time this much was
    /// added to them.
    let pruneEvery: Int

    private let directory: URL
    /// What is known of each file, by key. Each key has a lock of its own:
    /// reading one long log does not hold up the followers of another.
    private let entries = OSAllocatedUnfairLock(initialState: [String: Entry]())
    /// A look for room is due at launch.
    private let growth = OSAllocatedUnfairLock(initialState: Growth(pruning: true))
    /// How many lines reads have checked, for tests of how far a read
    /// runs ahead of its reader.
    let checked = OSAllocatedUnfairLock(initialState: 0)
    /// Runs a look for room away from whoever is writing: on a utility
    /// task, or when a test says.
    private let background: @Sendable (@escaping @Sendable () -> Void) -> Void

    /// The bytes added since the logs were last looked over for room, and
    /// whether a look is due or running.
    private struct Growth {
        var bytes = 0
        var pruning = false
    }

    public convenience init(directory: URL, limit: Int = 256 << 20, pruneEvery: Int = 8 << 20) {
        self.init(directory: directory, limit: limit, pruneEvery: pruneEvery) { work in
            Task.detached(priority: .utility) { work() }
        }
    }

    init(
        directory: URL,
        limit: Int,
        pruneEvery: Int,
        background: @escaping @Sendable (@escaping @Sendable () -> Void) -> Void
    ) {
        self.directory = directory
        self.limit = limit
        self.pruneEvery = pruneEvery
        self.background = background
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        pruneAway()
    }

    /// Names the log of `session` on the server at `base`, as paired by
    /// `pairing` (`Endpoint.pairing`): the server's and the pairing's
    /// parts first, so all the logs of one pairing can be told from them.
    /// An address is where a server is, not which pairing kept what: one
    /// paired again there keeps its own logs (#1904).
    public static func key(base: URL, pairing: String = "", session: String) -> String {
        "\(scope(base: base, pairing: pairing)).\(digest(session))"
    }

    private static func scope(base: URL, pairing: String) -> String {
        "\(digest(base.absoluteString)).\(digest(pairing))"
    }

    private static func digest(_ text: String) -> String {
        SHA256.hash(data: Data(text.utf8)).withUnsafeBytes {
            Hex.encode(UnsafeRawBufferPointer(rebasing: $0.prefix(12)))
        }
    }

    private static let suffix = ".ndjson"

    private func file(_ key: String) -> URL {
        directory.appending(path: key + Self.suffix)
    }

    private func entry(_ key: String) -> Entry {
        entries.withLock { entries in
            if let entry = entries[key] {
                return entry
            }
            let entry = Entry()
            entries[key] = entry
            return entry
        }
    }

    /// What a read of a log gave: its records, the last of them, and which
    /// file they are the start of, to add to that file and no other.
    ///
    /// The records come as their lines, checked but not decoded: a long
    /// log is decoded a slice at a time by whoever hands it over, so it
    /// is never held whole as events (#1903).
    public struct Kept: Sendable {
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
    public struct Lines: Sendable {
        var data = Data()
        var ranges: [Range<Int>] = []

        public var count: Int {
            ranges.count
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

    /// The kept records of a log after seq `after`, and the last of all
    /// of them. A line that is not the record after the one before it ends
    /// the log there: it is what a write cut short leaves, and the file is
    /// cut back to match. A file that does not start at the first record
    /// holds nothing.
    ///
    /// A view that comes back holds the records through `after` already.
    /// When the file is the one this launch read or wrote, to the byte,
    /// those lines are passed over undecoded: record n is line n. When it
    /// holds all of them and nothing more, the file is not read at all.
    ///
    /// All at once: `open` and `next` read the same in bounded slices.
    public func kept(_ key: String, after: UInt64 = 0) -> Kept {
        var reading = open(key, after: after)
        var data = Data()
        var ranges: [Range<Int>] = []
        while !reading.done {
            let lines = next(key, &reading, records: .max, bytes: .max)
            let base = data.count
            data.append(lines.data)
            ranges += lines.ranges.map { ($0.lowerBound + base) ..< ($0.upperBound + base) }
        }
        return Kept(
            lines: Lines(data: data, ranges: ranges), cursor: reading.cursor, generation: reading.generation,
            lineage: reading.cursor > 0 ? reading.lineage : nil, decoded: reading.decoded, passed: reading.passed
        )
    }

    /// A read of one log in slices (#1903), pinned to the file and the
    /// generation it began on: the per-file lock is held for one slice at
    /// a time, never across whatever its reader awaits between them.
    public struct Reading: Sendable {
        /// The last record checked so far; once `done`, the last of all.
        public internal(set) var cursor: UInt64 = 0
        public let generation: UInt64
        /// The life the file's records are of, if it was named for them.
        public let lineage: String?
        /// Whether the file may hold records: known before they are read.
        public let holdsRecords: Bool
        public internal(set) var done = false
        /// The file was replaced or deleted under the read, which ended
        /// there: what was handed over is all this read gives.
        public internal(set) var lost = false
        let file: UInt64?
        let after: UInt64
        var verified: Bool
        /// Bytes from the start of the file checked good so far.
        var offset = 0
        /// The last record handed over: a check started anew hands none twice.
        var handed: UInt64 = 0
        var decoded = 0, passed = 0
    }

    /// Starts a read of `key`'s records after `after`, reading none yet.
    public func open(_ key: String, after: UInt64 = 0) -> Reading {
        let url = file(key)
        return entry(key).state.withLock { state in
            let handle = try? FileHandle(forReadingFrom: url)
            defer { try? handle?.close() }
            guard let identity = handle.flatMap(Self.identity) else {
                if state.held?.file != nil || state.held == nil {
                    state.generation += 1
                }
                (state.held, state.lineage) = (Held(), nil)
                return Reading(
                    generation: state.generation, lineage: nil, holdsRecords: false, done: true,
                    file: nil, after: after, verified: false
                )
            }
            // opened now: the last to be deleted for room.
            try? FileManager.default.setAttributes([.modificationDate: Date()], ofItemAtPath: url.path)
            if after > 0, state.held == Held(cursor: after, bytes: identity.bytes, file: identity.file) {
                return Reading(
                    cursor: after, generation: state.generation, lineage: state.lineage, holdsRecords: true,
                    done: true, file: identity.file, after: after, verified: true
                )
            }
            let known = Held(cursor: state.held?.cursor ?? 0, bytes: identity.bytes, file: identity.file)
            let verified = after > 0 && after <= known.cursor && state.held == known
            if state.held?.file != identity.file {
                // not the file the followers so far were adding to.
                state.generation += 1
            }
            return Reading(
                generation: state.generation, lineage: lineage(key, of: identity.file),
                holdsRecords: identity.bytes > 0, file: identity.file, after: after, verified: verified
            )
        }
    }

    /// The next slice of a read: at most `records` lines and about
    /// `bytes`, at least one when there is one. Empty, and `done`, at the
    /// end; there the file is cut back to its good records, as `kept`
    /// does, and what it holds is noted for the followers adding to it.
    public func next(_ key: String, _ reading: inout Reading, records: Int, bytes: Int) -> Lines {
        guard !reading.done else { return Lines() }
        let url = file(key)
        let before = reading
        let (lines, after) = entry(key).state.withLock { state -> (Lines, Reading) in
            var reading = before
            guard state.generation == reading.generation, let handle = try? FileHandle(forUpdating: url),
                  let identity = Self.identity(handle), identity.file == reading.file,
                  let data = try? Data(contentsOf: url, options: .mappedIfSafe)
            else {
                (reading.done, reading.lost) = (true, true)
                return (Lines(), reading)
            }
            defer { try? handle.close() }
            let read = Self.read(data, from: &reading, records: records, bytes: bytes)
            if reading.done {
                if reading.offset < data.count {
                    try? handle.truncate(atOffset: UInt64(reading.offset))
                }
                state.held = Held(cursor: reading.cursor, bytes: UInt64(reading.offset), file: identity.file)
                state.lineage = reading.cursor > 0 ? reading.lineage : nil
            }
            return (read.lines(of: data), reading)
        }
        checked.withLock { $0 += after.decoded - before.decoded }
        reading = after
        return lines
    }

    /// Adds records to the log read as `generation`: each with its seq, in
    /// order, as the server's line. Those the log already holds are left
    /// out, so two followers of one session write each record once, and a
    /// record that is not the one after the log's last ends the batch.
    ///
    /// Nothing is added to a log that has not been read with `kept`, whose
    /// end is not known, nor to one deleted since: the file would hold the
    /// later records without the ones before them. Such a follower keeps
    /// nothing more, and the next to open the session starts the log over.
    ///
    /// `lineage` is the life of the journal the records are of, nil when
    /// the server named none. A log holds one life: the first records
    /// added name it, and a follower of another adds nothing, even
    /// records the log seems to hold already by their seq (#1562).
    public func keep(
        _ key: String, _ lines: [(seq: UInt64, line: Data)], in generation: UInt64, lineage: String? = nil
    ) {
        let url = file(key)
        let added = entry(key).state.withLock { state -> Int in
            guard state.generation == generation, var held = state.held,
                  held.cursor == 0 || state.lineage == lineage
            else { return 0 }
            var data = Data()
            var cursor = held.cursor
            for (seq, line) in lines where seq > cursor {
                guard seq == cursor + 1 else { break }
                data.append(line)
                data.append(0x0A)
                cursor = seq
            }
            guard !data.isEmpty else { return 0 }
            if held.file == nil {
                // the start of the log: whatever is at the path is not it,
                // nor any lineage noted beside it.
                FileManager.default.createFile(atPath: url.path, contents: nil)
                try? FileManager.default.removeItem(at: self.lineage(key))
            }
            guard let handle = try? FileHandle(forWritingTo: url), let found = Self.identity(handle),
                  held.file == nil || (found.file == held.file && found.bytes == held.bytes),
                  (try? handle.seekToEnd()) != nil, (try? handle.write(contentsOf: data)) != nil
            else {
                // deleted, replaced or cut short under this follower.
                state.retire()
                return 0
            }
            try? handle.close()
            if held.cursor == 0 {
                // the first records name the log's life, beside its file.
                if let lineage {
                    try? Data("\(found.file)\n\(lineage)".utf8).write(to: self.lineage(key), options: .atomic)
                } else {
                    try? FileManager.default.removeItem(at: self.lineage(key))
                }
            }
            state.lineage = lineage
            held = Held(cursor: cursor, bytes: found.bytes + UInt64(data.count), file: found.file)
            state.held = held
            return data.count
        }
        if added > 0 {
            grew(by: added)
        }
    }

    /// Deletes a log: its server's log started over, as a follower that
    /// asked against `generation` of it heard. The answer is the
    /// generation of the log that starts now, for that follower to keep;
    /// what the others still hold of the old log is not added to it.
    ///
    /// Nil when the log is no longer `generation`: another follower
    /// already started it over, or it was replaced or deleted since. An
    /// answer about the old log says nothing of that one, which is left
    /// alone; the follower starts its own view over and keeps nothing.
    public func forget(_ key: String, from generation: UInt64) -> UInt64? {
        entry(key).state.withLock { state in
            guard state.generation == generation else { return nil }
            try? FileManager.default.removeItem(at: file(key))
            try? FileManager.default.removeItem(at: lineage(key))
            state.generation += 1
            (state.held, state.lineage) = (Held(), nil)
            return state.generation
        }
    }

    private func lineage(_ key: String) -> URL {
        directory.appending(path: key + ".lineage")
    }

    /// The lineage noted for `key`'s file, if it was noted for `file`.
    private func lineage(_ key: String, of file: UInt64) -> String? {
        guard let text = try? String(contentsOf: lineage(key), encoding: .utf8) else { return nil }
        let parts = text.split(separator: "\n", maxSplits: 1).map(String.init)
        guard parts.count == 2, parts[0] == String(file) else { return nil }
        return parts[1]
    }

    /// Deletes every log one pairing of the server at `base` kept: the
    /// app forgot it, or paired the address again. The logs known in
    /// memory go too, as their followers may not have made their file
    /// yet: each is retired under its own lock, so a first write either
    /// comes before and is deleted, or after and is refused. Another
    /// pairing's logs at the same address are left alone, so a new one
    /// need not wait for this.
    ///
    /// Never on the caller's actor: a log being read holds its lock until
    /// the read is done, which for a long one not read before is seconds.
    @concurrent public func forget(base: URL, pairing: String) async {
        let prefix = Self.scope(base: base, pairing: pairing) + "."
        let known = entries.withLock { Array($0.keys) }
        for key in Set(keys() + known) where key.hasPrefix(prefix) {
            delete(key)
        }
    }

    /// The keys of the files on disk.
    private func keys() -> [String] {
        let found = try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
        return (found ?? []).map(\.lastPathComponent).filter { $0.hasSuffix(Self.suffix) }
            .map { String($0.dropLast(Self.suffix.count)) }
    }

    /// Deletes a log's file, unless `unless` says otherwise once nobody
    /// else is reading or adding to it. Its followers keep nothing more.
    private func delete(_ key: String, unless spare: @Sendable () -> Bool = { false }) {
        entry(key).state.withLock { state in
            guard !spare() else { return }
            try? FileManager.default.removeItem(at: file(key))
            try? FileManager.default.removeItem(at: lineage(key))
            state.retire()
        }
    }
}

// MARK: files

private extension EventLog {
    /// What is known of one file. `held` is nil when its end is not known:
    /// before its first read, and after it was deleted under a follower.
    /// `generation` changes whenever the file at the path is another one.
    struct State {
        var generation: UInt64 = 0
        var held: Held?
        /// The life of the journal the file's records are of, if named.
        var lineage: String?

        /// The file is gone or is not what it was: nothing is added to it
        /// until it is read again.
        mutating func retire() {
            generation += 1
            (held, lineage) = (nil, nil)
        }
    }

    /// The last record a file holds, how long it is and which file it is.
    /// `file` is nil while there is no file yet.
    struct Held: Equatable {
        var cursor: UInt64 = 0
        var bytes: UInt64 = 0
        var file: UInt64?
    }

    /// What one pass over a file gave: the records after the seq asked
    /// for, the last record of all, and how many bytes of the file are
    /// records in order from the first.
    struct Read {
        /// Where each record after the seq asked for is in the file.
        var records: [Range<Int>] = []

        /// The records' lines, copied out of `data`, which may be the
        /// file mapped and so change under a later reader.
        func lines(of data: Data) -> Lines {
            guard let start = records.first?.lowerBound, let end = records.last?.upperBound else { return Lines() }
            let copy = Data(data[(data.startIndex + start) ..< (data.startIndex + end)])
            return Lines(data: copy, ranges: records.map { ($0.lowerBound - start) ..< ($0.upperBound - start) })
        }
    }

    /// Only what the check of a line needs: decoding this parses the
    /// whole line, so it is valid JSON, without building its event.
    private struct Numbered: Decodable {
        var seq: UInt64 = 0
    }

    /// Reads on from where `reading` stands in `data`, giving at most
    /// `records` of the records after its `after`, and about `bytes` of
    /// them. Each line is decoded to see that it is the record after the
    /// one before it, unless the file is `verified` to be what was read
    /// or written before: its first `after` lines are then those records,
    /// as the journal numbers them from 1 with none left out. A verified
    /// read that does not reach the end of the file well is checked anew
    /// from the start, handing over none of its records twice.
    static func read(_ data: Data, from reading: inout Reading, records: Int, bytes: Int) -> Read {
        data.withUnsafeBytes { raw in
            var read = Read()
            guard let base = raw.baseAddress else {
                reading.done = true
                return read
            }
            func newline(from offset: Int) -> Int? {
                guard offset < raw.count,
                      let end = memchr(base + offset, 0x0A, raw.count - offset) else { return nil }
                return base.distance(to: end)
            }

            if reading.verified, reading.offset == 0, reading.cursor == 0 {
                // record n is line n: the first `after` pass undecoded.
                var good: Int? = 0
                for _ in 0 ..< reading.after {
                    good = good.flatMap(newline(from:)).map { $0 + 1 }
                }
                reading.verified = good != nil
                (reading.offset, reading.cursor, reading.passed) = good.map { ($0, reading.after, $0) } ?? (0, 0, 0)
            }
            let decoder = JSONDecoder()
            var taken = 0
            while true {
                if !read.records.isEmpty, read.records.count >= records || taken >= bytes {
                    return read
                }
                guard let end = newline(from: reading.offset) else { break }
                reading.decoded += 1
                let line = data[(data.startIndex + reading.offset) ..< (data.startIndex + end)]
                guard let record = try? decoder.decode(Numbered.self, from: line),
                      record.seq == reading.cursor + 1 else { break }
                if record.seq > max(reading.after, reading.handed) {
                    read.records.append(reading.offset ..< end)
                    reading.handed = record.seq
                    taken += end - reading.offset
                }
                reading.cursor = record.seq
                reading.offset = end + 1
            }
            if reading.verified, reading.offset != raw.count {
                // anything short of the whole file read well is checked anew.
                reading.verified = false
                (reading.offset, reading.cursor) = (0, 0)
                let more = Self.read(data, from: &reading, records: records - read.records.count, bytes: bytes - taken)
                read.records += more.records
                return read
            }
            reading.done = true
            return read
        }
    }

    final class Entry: Sendable {
        let state = OSAllocatedUnfairLock(initialState: State())
    }

    /// Which file a handle is open on, and its length: a path can come to
    /// name another file, an open handle cannot.
    static func identity(_ handle: FileHandle) -> (file: UInt64, bytes: UInt64)? {
        var status = stat()
        guard fstat(handle.fileDescriptor, &status) == 0 else { return nil }
        return (UInt64(status.st_ino), UInt64(status.st_size))
    }
}

// MARK: room

extension EventLog {
    /// Counts what was added, and has the logs looked over for room when
    /// it is enough: a launch that reads many long sessions outgrows the
    /// limit well before the next one. The writer does not wait for it:
    /// it is a follower about to give its view `live`.
    private func grew(by bytes: Int) {
        let due = growth.withLock { growth in
            growth.bytes += bytes
            guard growth.bytes >= pruneEvery, !growth.pruning else { return false }
            growth.pruning = true
            return true
        }
        if due {
            pruneAway()
        }
    }

    /// Looks the logs over for room in the background, one look at a
    /// time, and again when enough was added while it looked.
    private func pruneAway() {
        background { [self] in
            var again = true
            while again {
                growth.withLock { $0.bytes = 0 }
                prune()
                again = growth.withLock { growth in
                    growth.pruning = growth.bytes >= pruneEvery
                    return growth.pruning
                }
            }
        }
    }

    /// Deletes the logs not opened for a long time, then those opened
    /// longest ago until the rest fit the limit.
    func prune(now: Date = Date()) {
        // newest first, each with when it was opened and its size.
        let logs = keys().compactMap { key in
            opened(key).map { (key: key, at: $0) }
        }.sorted { $0.at.opened > $1.at.opened }
        var total = 0
        for log in logs {
            total += log.at.size
            guard total > limit || now.timeIntervalSince(log.at.opened) > Self.unusedFor else { continue }
            delete(log.key) { [self] in
                // opened or added to since the files were listed: it is
                // not the one opened longest ago any more.
                opened(log.key).map { $0.opened > log.at.opened } ?? true
            }
        }
    }

    /// When a log's file was last opened or added to, and its size.
    private func opened(_ key: String) -> (opened: Date, size: Int)? {
        let values = try? FileManager.default.attributesOfItem(atPath: file(key).path)
        guard let opened = values?[.modificationDate] as? Date, let size = values?[.size] as? Int else { return nil }
        return (opened, size)
    }
}
