import Foundation

// MARK: event stream

public extension EvClient {
    /// The session's events after `seq` `after`, then new ones as they
    /// arrive. What this device kept of the log comes first, from disk,
    /// and the server is asked only for what follows it. Reconnects with jittered backoff when the stream ends, and
    /// restarts from zero when the cursor is past the end of the log
    /// (signalled by a `.reset` element). Cancel the task to stop.
    ///
    /// `lineage` is the life of the journal the records through `after`
    /// are of, as a `.named` element last said; nil when none was (#1562).
    func follow(_ session: String, after: UInt64 = 0, lineage: String? = nil) -> AsyncStream<StreamElement> {
        AsyncStream { continuation in
            let task = Task {
                let key = EventLog.key(base: endpoint.baseURL, session: session)
                var position = Self.resume(key, after: after, lineage: lineage, from: log) { continuation.yield($0) }
                var backoff = Backoff()
                var attempt = 0
                while !Task.isCancelled {
                    if attempt > 0 {
                        continuation.yield(.disconnected)
                        await pause(backoff.next())
                    }
                    attempt += 1
                    do {
                        try await stream(session, key: key, from: &position) {
                            // an answer of 200 is not a stream that works: a
                            // proxy can give one and close it, over and over.
                            // only the end of the replay shows the server
                            // was there and had the session.
                            if case let .event(e) = $0, case .live = e.payload {
                                backoff = Backoff()
                            }
                            continuation.yield($0)
                        }
                    } catch let e as EvError where e.code == "undecodable" && position.undecodable >= 3 {
                        // the same line again after reconnecting: report it
                        // instead of following a feed with a hole in it.
                        continuation.yield(.failed(e))
                        break
                    } catch let e as EvError where e.code == "cursor" {
                        (position.cursor, position.held, position.lineage) = (0, 0, nil)
                        // the log that starts now is this follower's to
                        // keep, unless another started it over first: then
                        // the view starts over, and the log is that one's.
                        position.generation = log?.forget(key, from: position.generation) ?? position.generation
                        continuation.yield(.reset)
                    } catch let e as EvError where [401, 403, 404].contains(e.status) {
                        continuation.yield(.failed(e))
                        break
                    } catch {
                        if Task.isCancelled {
                            break
                        }
                    }
                }
                continuation.finish()
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    /// Where a follower holding records through `after`, of `lineage`,
    /// stands once it read what `log` kept, which it hands over first.
    private static func resume(
        _ key: String, after: UInt64, lineage: String?, from log: EventLog?, yield: (StreamElement) -> Void
    ) -> Position {
        var position = Position(cursor: after, held: after, lineage: lineage)
        guard let log else { return position }
        // the stream goes on from where the kept log ends, so the log stays
        // whole. when that is before `after`, the records between come
        // again and are passed over by whoever holds them.
        var kept = log.kept(key, after: after)
        if after > 0, kept.cursor > 0, kept.lineage != lineage {
            // what the caller holds and the kept log are not known to be one
            // journal's: the caller starts over from the kept log, which is
            // left as it is.
            yield(.reset)
            kept = log.kept(key)
            position.held = 0
        }
        position.cursor = kept.cursor
        position.held = max(position.held, kept.cursor)
        position.generation = kept.generation
        if kept.cursor > 0 {
            position.lineage = kept.lineage
        }
        if let lineage = position.lineage, kept.cursor > 0 {
            // named before its records, so a caller that folds them and goes
            // away before the server answers comes back as of their life.
            yield(.named(lineage))
        }
        // one element, not batches queued for a busy reader: the reader
        // folds it in slices, its actor free between.
        if !kept.events.isEmpty {
            yield(.events(kept.events))
        }
        return position
    }

    /// Where a follower stands: the last record it asks the server after,
    /// the last one whoever follows already holds, how many times in a
    /// row the next line could not be read, and which kept log its
    /// records go on from.
    internal struct Position {
        var cursor: UInt64
        /// Above `cursor` when the kept log is shorter than the view:
        /// the server's answer from `cursor` does not say it still has
        /// the records between, only its replay reaching them does.
        var held: UInt64 = 0
        var undecodable = 0
        var generation: UInt64 = 0
        /// The life of the journal the records held are of, as a server
        /// named it (#1562); nil when none did.
        var lineage: String?

        /// Takes an events answer that names `named` as its journal's
        /// life before its replay, or nil, or throws a cursor error: the
        /// view and the kept log start over from the first record.
        /// Records held are continued only by an answer of their own life.
        /// Records of no named life are continued only by an answer that
        /// names none either, as an older server's does: that keeps how
        /// such a server was always followed, and cannot tell its journal
        /// was replaced, so it gives no guarantee against a mixed history.
        mutating func admit(_ named: String?) throws {
            guard held > 0 || cursor > 0 else {
                lineage = named
                return
            }
            guard named == lineage else {
                throw EvError(status: 0, code: "cursor", message: "the session log is another life of it")
            }
        }
    }

    /// Reads one connection of the event stream, yielding what arrives
    /// and advancing `position`, until it ends or fails.
    private func stream(
        _ session: String,
        key: String,
        from position: inout Position,
        yield: (StreamElement) -> Void
    ) async throws {
        var r = request(
            "/v1/sessions/\(session)/events",
            // compact: without the provider's replay items and the text
            // of edits, which this app does not read and which are half of
            // a long log. a server that does not know the view sends all.
            query: [
                URLQueryItem(name: "after", value: String(position.cursor)),
                URLQueryItem(name: "view", value: "compact"),
            ]
        )
        // compressed: a long session's replay is megabytes, and half of
        // that as gzip. the server ends its compression where the replay
        // ends, so the live lines after it are not held back.
        r.timeoutInterval = 45
        let (bytes, response) = try await streams.bytes(for: r)
        if let http = response as? HTTPURLResponse, http.statusCode != 200 {
            var data = Data()
            for try await b in bytes {
                data.append(b)
            }
            try Self.check(response, data)
        }
        // the journal's life is named before its replay: records it does not
        // continue are never read into what is held (#1562).
        try position.admit((response as? HTTPURLResponse)?.value(forHTTPHeaderField: "X-Ev-Lineage"))
        yield(.connected)
        yield(.named(position.lineage))
        // records wait here to be kept: written a batch at a time, and
        // whenever the stream pauses at a line that is not a record.
        var unkept: [(seq: UInt64, line: Data)] = []
        var unkeptBytes = 0
        let generation = position.generation
        let lineage = position.lineage
        let decoder = JSONDecoder()
        defer { log?.keep(key, unkept, in: generation, lineage: lineage) }
        for try await line in bytes.lines where !line.isEmpty {
            // an unreadable line may be a record: stop here rather than let
            // the next record's seq skip it. unknown types decode as .other.
            let encoded = Data(line.utf8)
            guard let event = try? decoder.decode(Event.self, from: encoded) else {
                position.undecodable += 1
                throw EvError(status: 0, code: "undecodable", message: "the server sent an event this app cannot read")
            }
            position.undecodable = 0
            if case .live = event.payload, position.cursor < position.held {
                // the replay ended before records the view holds: the
                // journal started over since. the view starts over too,
                // as from a cursor past the end, and so does the kept log.
                throw EvError(status: 0, code: "cursor", message: "the session log is shorter than the view's")
            }
            if event.seq > 0 {
                position.cursor = max(position.cursor, event.seq)
                if log != nil {
                    unkept.append((event.seq, encoded))
                    unkeptBytes += encoded.count
                }
            }
            if let log, !unkept.isEmpty, event.seq == 0 || unkeptBytes > 256 << 10 {
                log.keep(key, unkept, in: generation, lineage: lineage)
                unkept = []
                unkeptBytes = 0
            }
            yield(.event(event))
        }
    }

    enum StreamElement: Sendable {
        case connected
        case disconnected
        /// The log is shorter than our cursor: drop what we hold, the
        /// replay starts from the first record.
        case reset
        case event(Event)
        /// Records of the kept log, in order, before the stream connects.
        case events([Event])
        /// The life of the journal what was handed over is of, nil when
        /// the server names none: given back to `follow` with its cursor.
        case named(String?)
        /// A failure that a reconnect cannot fix, such as a bad token.
        case failed(EvError)
    }
}
