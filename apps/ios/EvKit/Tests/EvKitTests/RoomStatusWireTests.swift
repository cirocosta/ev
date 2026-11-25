@testable import EvKit
import Foundation
import Testing

/// Answers a room's status requests to its own host with a script of
/// bodies, in order, and keeps each request's query and attempt header.
private final class StatusStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var scripts: [String: [String]] = [:]
    private nonisolated(unsafe) static var asked: [String: [(query: String?, attempt: String?)]] = [:]
    private nonisolated(unsafe) static var registered = false

    static func client(answering bodies: [String]) -> (EvClient, String) {
        let host = "room-status-\(UUID().uuidString.lowercased()).test"
        lock.withLock {
            scripts[host] = bodies
            if !registered {
                registered = true
                URLProtocol.registerClass(StatusStub.self)
            }
        }
        return (EvClient(endpoint: Endpoint(baseURL: URL(string: "http://\(host)")!, token: "")), host)
    }

    static func requests(_ host: String) -> [(query: String?, attempt: String?)] {
        lock.withLock { asked[host] ?? [] }
    }

    override static func canInit(with request: URLRequest) -> Bool {
        let host = request.url?.host ?? ""
        return lock.withLock { scripts[host] != nil }
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let url = request.url, let host = url.host else { return }
        let body = Self.lock.withLock {
            Self.asked[host, default: []].append((url.query, request.value(forHTTPHeaderField: "X-Ev-Voice-Attempt")))
            return Self.scripts[host]?.isEmpty == false ? Self.scripts[host]!.removeFirst() : "{}"
        }
        let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

/// The status exchange as sent: the first read asks in full, the next asks
/// with the revision read, under the same attempt; a brief answer keeps
/// what was read and counts its own bytes; a change replaces it (#1417).
@Test func aStatusIsAskedSinceTheRevisionRead() async throws {
    func room(_ revision: Int, _ text: String) -> String {
        #"{"room":"r","generation":1,"state":"listening","muted":false,"epoch":1,"revision":\#(revision),"#
            + #""transcripts":[{"id":"t1","role":"user","text":"\#(text)","final":false}]}"#
    }
    let brief = #"{"unchanged":true}"#
    let (client, host) = StatusStub.client(answering: [room(7, "hel"), brief, room(8, "hello")])
    let key = RoomKey(session: "s", room: "r", generation: 1, attempt: "a1")
    let first = try await client.room(key)
    let same = try await client.room(key, kept: first)
    let next = try await client.room(key, kept: same)
    let asked = StatusStub.requests(host)
    #expect(asked.map(\.query) == [nil, "since=7", "since=7"])
    #expect(asked.allSatisfy { $0.attempt == "a1" })
    #expect(first.revision == 7 && first.transcripts.first?.text == "hel")
    #expect(same.revision == 7 && same.transcripts == first.transcripts, "the brief answer keeps what was read")
    #expect(same.bytes == brief.utf8.count && brief.utf8.count == 18)
    #expect(next.revision == 8 && next.transcripts.first?.text == "hello")
    #expect(next.bytes == room(8, "hello").utf8.count)
}
