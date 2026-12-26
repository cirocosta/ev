@testable import EvKit
import Foundation

/// Stands in for a server: each client has a script that answers its
/// requests in the order they arrive, and a record of what it asked.
final class ServerStub: URLProtocol, @unchecked Sendable {
    struct Answer {
        var status = 200
        var headers: [String: String] = [:]
        var body = Data()
        /// Successful session-event answers normally follow the current contract.
        var namesSessionEvents = true

        static func lines(_ lines: [String]) -> Answer {
            Answer(body: Data(lines.map { $0 + "\n" }.joined().utf8))
        }
    }

    private struct Asked {
        var script: (Int, URLRequest) -> Answer
        var requests: [URLRequest] = []
    }

    private static let lock = NSLock()
    /// By the name a client gives itself: two clients of one address, as
    /// two launches of the app are, each have their own script.
    private nonisolated(unsafe) static var clients: [String: Asked] = [:]

    /// A new client of the stub server, answered by `script`, which is
    /// given how many requests of this client came before.
    static func client(
        log: EventLog? = nil,
        pairing: String = "",
        pause: @escaping @Sendable (ClosedRange<Double>) async -> Void = { _ in await Task.yield() },
        script: @escaping (Int, URLRequest) -> Answer
    ) -> EvClient {
        let name = "test-\(UUID().uuidString)"
        lock.withLock { clients[name] = Asked(script: script) }
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [ServerStub.self]
        let endpoint = Endpoint(baseURL: URL(string: "http://stub.test")!, token: "", pairing: pairing)
        return EvClient(endpoint: endpoint, clientName: name, configuration: configuration, log: log, pause: pause)
    }

    static func requests(of client: EvClient) -> [URLRequest] {
        lock.withLock { clients[client.clientName]?.requests ?? [] }
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let url = request.url else { return }
        let name = request.value(forHTTPHeaderField: "X-Ev-Client") ?? ""
        let answer = Self.lock.withLock { () -> Answer in
            guard var asked = Self.clients[name] else { return Answer(status: 500) }
            let answer = asked.script(asked.requests.count, request)
            asked.requests.append(request)
            Self.clients[name] = asked
            return answer
        }
        var headers = answer.headers
        if answer.status == 200, answer.namesSessionEvents, url.path.hasPrefix("/v1/sessions/"),
           url.path.hasSuffix("/events"),
           !headers.keys.contains(where: { $0.caseInsensitiveCompare("X-Ev-Lineage") == .orderedSame })
        {
            headers["X-Ev-Lineage"] = "fixture-life"
        }
        let response = HTTPURLResponse(
            url: url, statusCode: answer.status, httpVersion: "HTTP/1.1", headerFields: headers
        )!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: answer.body)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}
