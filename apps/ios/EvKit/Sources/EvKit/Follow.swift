import Foundation

// MARK: event stream

public extension EvClient {
    /// The session's events after `seq` `after`, then new ones as they
    /// arrive. What this device kept of the log comes first, from disk,
    /// and the server is asked only for what follows it. Reconnects with jittered backoff when the stream ends, and
    /// restarts from zero when the cursor is past the end of the log
    /// (signalled by a `.reset` element). Cancel the task to stop.
    func follow(_ session: String, after: UInt64 = 0) -> AsyncStream<StreamElement> {
        AsyncStream { continuation in
            let task = Task {
                var position = Position(cursor: after, held: after)
                let key = EventLog.key(base: endpoint.baseURL, session: session)
                if let log {
                    // the stream goes on from where the kept log ends, so
                    // the log stays whole. when that is before `after`,
                    // the records between come again and are passed over
                    // by whoever holds them.
                    // one element, not batches queued for a busy reader:
                    // the reader folds it in slices, its actor free between.
                    let kept = log.kept(key, after: after)
                    if !kept.events.isEmpty {
                        continuation.yield(.events(kept.events))
                    }
                    position.cursor = kept.cursor
                    position.held = max(after, kept.cursor)
                    position.generation = kept.generation
                    position.lineage = kept.lineage
                }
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
        /// The life of the journal the records held are of, once a replay
        /// named it (#1562).
        var lineage: String?

        /// Takes a replay's `live`, the replay having reached seq
        /// `reached`, or throws a cursor error: the view and the kept log
        /// start over. `resumed`: the answer began after records held.
        mutating func admit(_ live: Live, reached: UInt64, resumed: Bool) throws {
            if reached < held {
                // the replay ended before records the view holds: the
                // journal started over since, as from a cursor past the end.
                throw EvError(status: 0, code: "cursor", message: "the session log is shorter than the view's")
            }
            guard let named = live.lineage else { return }
            // records held of another life, or of none named when this
            // answer began after them, are not this journal's.
            if lineage.map({ $0 != named }) ?? resumed {
                throw EvError(status: 0, code: "cursor", message: "the session log is another life of it")
            }
            lineage = named
        }
    }

    /// Opens the event stream of `session` after seq `after`.
    private func events(_ session: String, after: UInt64) async throws -> URLSession.AsyncBytes {
        var r = request(
            "/v1/sessions/\(session)/events",
            // compact: without the provider's replay items and the text
            // of edits, which this app does not read and which are half of
            // a long log. a server that does not know the view sends all.
            query: [
                URLQueryItem(name: "after", value: String(after)),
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
        return bytes
    }

    /// Reads one connection of the event stream, yielding what arrives
    /// and advancing `position`, until it ends or fails.
    private func stream(
        _ session: String,
        key: String,
        from position: inout Position,
        yield: (StreamElement) -> Void
    ) async throws {
        let bytes = try await events(session, after: position.cursor)
        yield(.connected)
        // records wait here to be kept: written a batch at a time, and
        // whenever the stream pauses at a line that is not a record.
        var unkept: [(seq: UInt64, line: Data)] = []
        var unkeptBytes = 0
        let generation = position.generation
        defer { log?.keep(key, unkept, in: generation) }
        // a replay after records already held is held back until its
        // `live` says it is of the same life of the journal: a journal
        // restored or replaced since may number its records the same, and
        // its records after the old ones would make one history of two.
        let resumed = position.cursor > 0
        var staged: [(event: Event, line: Data)]? = resumed ? [] : nil
        // what a record does once it is known to be this journal's.
        func take(_ event: Event, _ line: Data) {
            if event.seq > 0 {
                position.cursor = max(position.cursor, event.seq)
                if log != nil {
                    unkept.append((event.seq, line))
                    unkeptBytes += line.count
                }
            }
            if let log, !unkept.isEmpty, event.seq == 0 || unkeptBytes > 256 << 10 {
                log.keep(key, unkept, in: generation)
                unkept = []
                unkeptBytes = 0
            }
            yield(.event(event))
        }
        for try await line in bytes.lines where !line.isEmpty {
            // an unreadable line may be a record: stop here rather than let
            // the next record's seq skip it. unknown types decode as .other.
            guard let event = try? JSONDecoder().decode(Event.self, from: Data(line.utf8)) else {
                position.undecodable += 1
                throw EvError(status: 0, code: "undecodable", message: "the server sent an event this app cannot read")
            }
            position.undecodable = 0
            guard case let .live(live) = event.payload else {
                if staged != nil {
                    staged?.append((event, Data(line.utf8)))
                } else {
                    take(event, Data(line.utf8))
                }
                continue
            }
            let reached = max(position.cursor, staged?.last { $0.event.seq > 0 }?.event.seq ?? 0)
            try position.admit(live, reached: reached, resumed: resumed)
            for (held, line) in staged ?? [] {
                take(held, line)
            }
            staged = nil
            take(event, Data(line.utf8))
            if let lineage = position.lineage {
                log?.vouch(key, lineage: lineage, in: generation)
            }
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
        /// A failure that a reconnect cannot fix, such as a bad token.
        case failed(EvError)
    }
}
