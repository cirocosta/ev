import EvKit
import Foundation
import Synchronization

package enum FollowUpdate: Sendable {
    case conversation(Conversation)
    case reconnecting(Conversation?)
}

package extension Daemon {
    func follow(
        domain: DaemonInfo.Owner, chapter: Chapter,
    ) -> AsyncThrowingStream<FollowUpdate, Error> {
        let (stream, output) = AsyncThrowingStream<FollowUpdate, Error>
            .makeStream(bufferingPolicy: .bufferingNewest(1))
        let task = Task {
            do {
                try await follow(domain: domain, chapter: chapter, output: output)
                output.finish()
            } catch is CancellationError {
                output.finish()
            } catch is DecodingError {
                output.finish(throwing: DaemonError.invalid("Could not read a session record."))
            } catch {
                output.finish(throwing: error)
            }
        }
        output.onTermination = { @Sendable _ in task.cancel() }
        return stream
    }

    private func follow(
        domain: DaemonInfo.Owner, chapter: Chapter,
        output: AsyncThrowingStream<FollowUpdate, Error>.Continuation,
    ) async throws {
        let journal = Mutex(Journal(domain: domain, chapter: chapter))
        var delay = 400
        var resets = 0
        var lastLive: Conversation?
        while !Task.isCancelled {
            let cursor = journal.withLock { $0.reconnect() }
            do {
                try await verify(domain)
                let path = "/v1/sessions/\(chapter.id)/events?after=\(cursor)&view=compact"
                _ = try await http.request(path, method: "GET", body: Data()) { lineage, data in
                    if let view = try journal.withLock({ try $0.receive(lineage: lineage, bytes: data) }) {
                        output.yield(.conversation(view))
                        if view.closed {
                            throw StreamEnd.closed
                        }
                    }
                }
            } catch StreamEnd.closed {
                return
            } catch StreamEnd.reset, DaemonError.refused(409, "cursor", _, _) {
                guard resets < 2 else { throw DaemonError.invalid("The session history is inconsistent.") }
                resets += 1
                journal.withLock { $0 = Journal(domain: domain, chapter: chapter) }
                lastLive = nil
                output.yield(.reconnecting(nil))
                continue
            } catch DaemonError.unavailable, DaemonError.refused(410, _, _, _),
                DaemonError.refused(500 ... 599, _, _, _)
            {
                // Keep the last applied sequence. Do not replay commands.
            }
            if let view = journal.withLock({ $0.snapshot }) {
                lastLive = view
                delay = 400
                resets = 0
            }
            // The newest update may replace a frame the UI has not read yet.
            output.yield(.reconnecting(lastLive))
            try await Task.sleep(for: .milliseconds(Int.random(in: (delay / 2) ... delay)))
            delay = min(5000, 2 * delay)
        }
    }

    internal func verify(_ owner: DaemonInfo.Owner) async throws {
        guard try await host().owner == owner else {
            throw DaemonError.invalid("The local server or account changed. Reload the assistant list.")
        }
    }

    /// Poll only visible, linked local workers. The endpoint never opens a
    /// worker session. An older response cannot describe a different list.
    func statuses(_ request: LinkedStatusRequest, on domain: DaemonInfo.Owner) async throws -> LinkedStatusResponse {
        try await verify(domain)
        let path = "/v1/sessions/\(request.parent)/incarnations/\(request.incarnation)/linked-status"
            + "?lineage=\(request.lineage)&children=\(request.children.joined(separator: ","))"
        let result: LinkedStatusResponse = try await read(path)
        guard result.matches(request) else {
            throw DaemonError.invalid("The linked sessions changed.")
        }
        return result
    }
}
