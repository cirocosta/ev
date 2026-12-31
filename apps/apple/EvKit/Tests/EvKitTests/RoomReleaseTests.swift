@testable import EvKit
import Foundation
import Testing

/// Answers room requests to its own hosts, which the room calls send
/// through the shared session.
private final class RoomStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var answers: [String: Int] = [:]
    private nonisolated(unsafe) static var registered = false

    static func client(answering status: Int) -> EvClient {
        let host = "room-release-\(UUID().uuidString.lowercased()).test"
        lock.withLock {
            answers[host] = status
            if !registered {
                registered = true
                URLProtocol.registerClass(RoomStub.self)
            }
        }
        return EvClient(endpoint: Endpoint(baseURL: URL(string: "http://\(host)")!, token: ""))
    }

    override static func canInit(with request: URLRequest) -> Bool {
        let host = request.url?.host ?? ""
        return lock.withLock { answers[host] != nil }
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let url = request.url else { return }
        let status = Self.lock.withLock { Self.answers[url.host ?? ""] ?? 500 }
        let method = request.httpMethod ?? ""
        let attempt = request.value(forHTTPHeaderField: "X-Ev-Voice-Attempt") ?? ""
        // only the release this test means: DELETE on the rooms, by attempt.
        let fine = method == "DELETE" && url.path == "/v1/sessions/s/voice/rooms" && attempt == "a1"
        let response = HTTPURLResponse(url: url, statusCode: fine ? status : 400, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(fine && status == 204 ? [] : Array("{}".utf8)))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

/// A release by attempt is confirmed only by the server's 204: a 404, which
/// may mean another scope or no session at that instant, and any other
/// success are no receipt that the attempt is fenced (#1495).
@Test(arguments: [(204, true), (404, false), (200, false), (202, false), (500, false)])
func onlyANoContentAnswerConfirmsARelease(status: Int, confirmed: Bool) async {
    let client = RoomStub.client(answering: status)
    #expect(await client.releaseRoom(session: "s", attempt: "a1") == confirmed)
}
