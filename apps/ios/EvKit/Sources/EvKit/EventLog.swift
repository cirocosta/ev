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
public final class EventLog: Sendable {
    /// The log in the app's caches, which the system may empty and no
    /// backup holds.
    public static let standard: EventLog? = FileManager.default
        .urls(for: .cachesDirectory, in: .userDomainMask).first
        .map { EventLog(directory: $0.appending(path: "session-logs")) }

    /// Past this many bytes, the logs opened longest ago are deleted.
    static let limit = 256 << 20
    /// A log not opened in this long is deleted.
    static let unusedFor: TimeInterval = 14 * 24 * 3600

    private let directory: URL
    /// The last record each file holds, by key, for the files read so far.
    private let held = OSAllocatedUnfairLock(initialState: [String: UInt64]())

    public init(directory: URL) {
        self.directory = directory
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        Task.detached(priority: .utility) { [self] in prune() }
    }

    /// Names the log of `session` on the server at `base`: the server's
    /// part first, so all the logs of one server can be told from it.
    public static func key(base: URL, session: String) -> String {
        "\(digest(base.absoluteString)).\(digest(session))"
    }

    private static func digest(_ text: String) -> String {
        SHA256.hash(data: Data(text.utf8)).prefix(12).map { String(format: "%02x", $0) }.joined()
    }

    private func file(_ key: String) -> URL {
        directory.appending(path: "\(key).ndjson")
    }

    /// The kept records of a log, and the last of them. A line that is not
    /// a record after the one before it ends the log there: it is what a
    /// write cut short leaves, and the file is cut back to match.
    public func kept(_ key: String) -> (events: [Event], cursor: UInt64) {
        let url = file(key)
        guard let data = try? Data(contentsOf: url, options: .mappedIfSafe) else {
            held.withLock { $0[key] = 0 }
            return ([], 0)
        }
        var events: [Event] = []
        var cursor: UInt64 = 0
        var good = 0
        var start = data.startIndex
        let decoder = JSONDecoder()
        while start < data.endIndex, let end = data[start...].firstIndex(of: 0x0A) {
            guard let event = try? decoder.decode(Event.self, from: data[start ..< end]), event.seq > cursor else {
                break
            }
            events.append(event)
            cursor = event.seq
            start = end + 1
            good = start - data.startIndex
        }
        if good < data.count, let handle = try? FileHandle(forWritingTo: url) {
            try? handle.truncate(atOffset: UInt64(good))
            try? handle.close()
        }
        // opened now: the last to be deleted for room.
        try? FileManager.default.setAttributes([.modificationDate: Date()], ofItemAtPath: url.path)
        let last = cursor
        held.withLock { $0[key] = last }
        return (events, cursor)
    }

    /// Adds records to a log: each with its seq, in order, as the server's
    /// line. Those the log already holds are left out, so two followers of
    /// one session write each record once. Nothing is added to a log that
    /// has not been read with `kept`, whose end is not known.
    public func keep(_ key: String, _ lines: [(seq: UInt64, line: Data)]) {
        held.withLock { held in
            guard var cursor = held[key] else { return }
            var data = Data()
            for (seq, line) in lines where seq > cursor {
                data.append(line)
                data.append(0x0A)
                cursor = seq
            }
            guard !data.isEmpty else { return }
            let url = file(key)
            if !FileManager.default.fileExists(atPath: url.path) {
                FileManager.default.createFile(atPath: url.path, contents: nil)
            }
            guard let handle = try? FileHandle(forWritingTo: url) else { return }
            defer { try? handle.close() }
            guard (try? handle.seekToEnd()) != nil, (try? handle.write(contentsOf: data)) != nil else { return }
            held[key] = cursor
        }
    }

    /// Deletes a log: its server's log started over.
    public func forget(_ key: String) {
        held.withLock {
            try? FileManager.default.removeItem(at: file(key))
            $0[key] = 0
        }
    }

    /// Deletes every log of the server at `base`: the app forgot it.
    public func forget(base: URL) {
        let prefix = Self.digest(base.absoluteString) + "."
        held.withLock { held in
            let found = try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
            for url in found ?? [] where url.lastPathComponent.hasPrefix(prefix) {
                try? FileManager.default.removeItem(at: url)
            }
            for key in held.keys where key.hasPrefix(prefix) {
                held[key] = 0
            }
        }
    }

    /// Deletes the logs not opened for a long time, then those opened
    /// longest ago until the rest fit the limit.
    func prune(now: Date = Date()) {
        let keys: [URLResourceKey] = [.contentModificationDateKey, .fileSizeKey]
        let found = try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: keys)
        // newest first, each with when it was opened and its size.
        let logs = (found ?? []).compactMap { url -> (url: URL, values: URLResourceValues)? in
            guard let values = try? url.resourceValues(forKeys: Set(keys)),
                  values.contentModificationDate != nil, values.fileSize != nil else { return nil }
            return (url, values)
        }.sorted { ($0.values.contentModificationDate ?? now) > ($1.values.contentModificationDate ?? now) }
        var total = 0
        for log in logs {
            total += log.values.fileSize ?? 0
            let opened = log.values.contentModificationDate ?? now
            if total > Self.limit || now.timeIntervalSince(opened) > Self.unusedFor {
                try? FileManager.default.removeItem(at: log.url)
            }
        }
    }
}
