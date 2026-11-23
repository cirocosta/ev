@testable import EvKit
import Foundation

/// Stands in for a server: each host has a script that answers its
/// requests in the order they arrive, and a record of what was asked.
final class ServerStub: URLProtocol, @unchecked Sendable {
    struct Answer {
        var status = 200
        var headers: [String: String] = [:]
        var body = Data()

        static func lines(_ lines: [String]) -> Answer {
            Answer(body: Data(lines.map { $0 + "\n" }.joined().utf8))
        }
    }

    private struct Host {
        var script: (Int, URLRequest) -> Answer = { _, _ in Answer() }
        var requests: [URLRequest] = []
    }

    private static let lock = NSLock()
    private nonisolated(unsafe) static var hosts: [String: Host] = [:]

    /// A client of a server no other test talks to, answered by `script`,
    /// which is given how many requests came before.
    static func client(
        log: EventLog? = nil,
        pause: @escaping @Sendable (ClosedRange<Double>) async -> Void = { _ in await Task.yield() },
        script: @escaping (Int, URLRequest) -> Answer
    ) -> EvClient {
        let host = "stub-\(UUID().uuidString.lowercased()).test"
        lock.withLock { hosts[host] = Host(script: script) }
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [ServerStub.self]
        let endpoint = Endpoint(baseURL: URL(string: "http://\(host)")!, token: "")
        return EvClient(endpoint: endpoint, clientName: "test", configuration: configuration, log: log, pause: pause)
    }

    static func requests(of client: EvClient) -> [URLRequest] {
        lock.withLock { hosts[client.endpoint.baseURL.host() ?? ""]?.requests ?? [] }
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let url = request.url, let name = url.host() else { return }
        let answer = Self.lock.withLock { () -> Answer in
            guard var host = Self.hosts[name] else { return Answer(status: 500) }
            let answer = host.script(host.requests.count, request)
            host.requests.append(request)
            Self.hosts[name] = host
            return answer
        }
        let response = HTTPURLResponse(
            url: url, statusCode: answer.status, httpVersion: "HTTP/1.1", headerFields: answer.headers
        )!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: answer.body)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}
