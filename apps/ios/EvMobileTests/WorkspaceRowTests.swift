@testable import ev
@testable import EvKit
import SwiftUI
import Synchronization
import Testing

private final class ChartProtocol: URLProtocol, @unchecked Sendable {
    static let visits = Mutex([String: [URL]]())
    override static func canInit(with _: URLRequest) -> Bool { true }
    override static func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let url = request.url!
        Self.visits.withLock { $0[request.value(forHTTPHeaderField: "X-Ev-Client")!, default: []].append(url) }
        let data = UIGraphicsImageRenderer(size: CGSize(width: 4, height: 3)).pngData { context in
            UIColor.blue.setFill(); context.fill(CGRect(x: 0, y: 0, width: 4, height: 3))
        }
        client?.urlProtocol(self, didReceive: HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: ["Content-Type": "image/png"])!, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: data)
        client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

@MainActor struct WorkspaceRowTests {
    @Test func finishedRowsAskOnlyTheirOwner() async throws {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ChartProtocol.self]
        let name = UUID().uuidString
        let client = EvClient(endpoint: Endpoint(baseURL: URL(string: "http://fixture.test")!, token: ""), clientName: name, configuration: config)
        let info = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"fixture","incarnation":"one","cwd":"/work"}"#.utf8))
        let model = SessionModel(client: client, id: info.id, info: info)
        let syntax = "![Chart](/work/chart.png)"
        let long = String(repeating: "Synthetic sentence. ", count: 100) + syntax
        let parts = FeedLine.parts(ofParagraph: long)
        #expect(parts.count > 1)
        let view = VStack {
            FeedLineRow(line: FeedLine(id: "short", gap: 0, content: .prose(.paragraph(syntax))), model: model)
            FeedLineRow(line: FeedLine(id: "long", gap: 0, content: .text(parts.last!)), model: model)
            FeedLineRow(line: FeedLine(id: "code", gap: 0, content: .prose(.code(language: "", text: syntax))), model: model)
            MarkdownText(source: syntax, streaming: true)
        }
        let scene = try #require(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.rootViewController = UIHostingController(rootView: view)
        window.isHidden = false
        defer { window.isHidden = true }
        for _ in 0..<100 {
            if ChartProtocol.visits.withLock({ $0[name, default: []].count }) >= 2 { break }
            try await Task.sleep(for: .milliseconds(30))
        }
        try await Task.sleep(for: .milliseconds(150))
        let visits = ChartProtocol.visits.withLock { $0[name, default: []] }
        #expect(visits.count == 2)
        #expect(visits.allSatisfy { $0.path == "/v1/sessions/fixture/document/image" })
    }
}
