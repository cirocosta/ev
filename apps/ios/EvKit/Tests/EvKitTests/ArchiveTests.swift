@testable import EvKit
import Foundation
import Testing

/// A server with one session: how it stands, what an archive answers,
/// and the requests it got.
private final class ArchiveStub: URLProtocol, @unchecked Sendable {
    struct Script {
        /// The session's status at each read, the last one repeating.
        var statuses: [String]
        /// The archive's answer: a status and a body.
        var archive: (Int, String) = (200, "{}")
    }

    private static let lock = NSLock()
    private nonisolated(unsafe) static var scripts: [String: Script] = [:]
    private nonisolated(unsafe) static var seen: [String: [String]] = [:]

    /// Scripts are kept by host, so tests that run at once do not share one.
    static func client(_ script: Script) -> EvClient {
        let host = "archive-\(UUID().uuidString.lowercased()).test"
        lock.withLock { scripts[host] = script }
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ArchiveStub.self]
        return EvClient(
            endpoint: Endpoint(baseURL: URL(string: "http://\(host)")!, token: ""), clientName: "test",
            configuration: config
        )
    }

    static func requests(_ client: EvClient) -> [String] {
        lock.withLock { seen[client.endpoint.baseURL.host ?? ""] ?? [] }
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let url = request.url, let host = url.host, let method = request.httpMethod else { return }
        let (status, body) = Self.lock.withLock { () -> (Int, String) in
            Self.seen[host, default: []].append("\(method) \(url.path)")
            guard var script = Self.scripts[host] else { return (500, "{}") }
            if method == "PUT" {
                return script.archive
            }
            let now = script.statuses.count > 1 ? script.statuses.removeFirst() : script.statuses[0]
            Self.scripts[host] = script
            let archive = now == "closed" ? #","archive":{}"# : ""
            return (
                200,
                #"{"id":"s1","cwd":"/tmp","title":"t","status":"\#(now)","updated":"2026-10-18T18:00:00Z"\#(archive)}"#
            )
        }
        let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

private let read = "GET /v1/sessions/s1"
private let archive = "PUT /v1/sessions/s1/archive"

/// An idle session is archived as asked; a running one is left alone
/// until the person agrees to stop its turn.
@Test func anArchiveDoesNotStopATurnUnasked() async throws {
    let idle = ArchiveStub.client(.init(statuses: ["idle"]))
    #expect(try await idle.archive("s1", stoppingTurn: false) == .done)
    #expect(ArchiveStub.requests(idle) == [read, archive])

    // the server is asked, not the page: nothing is sent to archive.
    let running = ArchiveStub.client(.init(statuses: ["running"]))
    #expect(try await running.archive("s1", stoppingTurn: false) == .wouldStopTurn)
    #expect(ArchiveStub.requests(running) == [read])

    // agreed: archived, with no second question.
    #expect(try await running.archive("s1", stoppingTurn: true) == .done)
    #expect(ArchiveStub.requests(running) == [read, archive])
}

/// A turn that waits on a person is a turn: the server reports `approval`
/// and `question` before `running`, and an archive stops that turn too.
/// For each, only the read is sent until the person agrees.
@Test(arguments: ["running", "approval", "question"])
func anArchiveDoesNotStopAnActiveTurnUnasked(status: String) async throws {
    let active = ArchiveStub.client(.init(statuses: [status]))
    #expect(try await active.archive("s1", stoppingTurn: false) == .wouldStopTurn)
    #expect(ArchiveStub.requests(active) == [read])
    #expect(try await active.archive("s1", stoppingTurn: true) == .done)
    #expect(ArchiveStub.requests(active) == [read, archive])
}

/// A refusal leaves the session open and is the error; a failure after
/// the session closed is an archive with a problem, not one to retry.
@Test func aFailedArchiveSaysWhetherTheSessionClosed() async throws {
    let refused = ArchiveStub.client(.init(
        statuses: ["idle"], archive: (409, #"{"error":"the workspace has changes","code":"conflict"}"#)
    ))
    let error = await #expect(throws: EvError.self) { try await refused.archive("s1", stoppingTurn: false) }
    #expect(error?.message == "the workspace has changes")
    #expect(ArchiveStub.requests(refused) == [read, archive, read])

    let closed = ArchiveStub.client(.init(
        statuses: ["idle", "closed"], archive: (500, #"{"error":"could not remove the workspace"}"#)
    ))
    #expect(try await closed.archive("s1", stoppingTurn: false)
        == .doneWith(problem: "could not remove the workspace"))
}
