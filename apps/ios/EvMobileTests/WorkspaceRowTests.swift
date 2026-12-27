@testable import ev
@testable import EvKit
import SwiftUI
import Synchronization
import Testing

private final class ChartProtocol: URLProtocol, @unchecked Sendable {
    static let visits = Mutex([String: [URL]]())
    static let cancelled = Mutex(Set<String>())
    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        let url = request.url!
        Self.visits.withLock { $0[request.value(forHTTPHeaderField: "X-Ev-Client")!, default: []].append(url) }
        if url.query?.contains("path=held.png&") == true {
            return
        }
        let data = UIGraphicsImageRenderer(size: CGSize(width: 4, height: 3)).pngData { context in
            UIColor.blue.setFill(); context.fill(CGRect(x: 0, y: 0, width: 4, height: 3))
        }
        client?.urlProtocol(
            self,
            didReceive: HTTPURLResponse(
                url: url,
                statusCode: 200,
                httpVersion: nil,
                headerFields: ["Content-Type": "image/png"]
            )!,
            cacheStoragePolicy: .notAllowed
        )
        client?.urlProtocol(self, didLoad: data)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {
        if request.url?.query?.contains("path=held.png&") == true {
            _ = Self.cancelled.withLock { $0.insert(request.value(forHTTPHeaderField: "X-Ev-Client")!) }
        }
    }
}

@MainActor struct WorkspaceRowTests {
    private func owner() throws -> (SessionModel, String) {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ChartProtocol.self]
        let name = UUID().uuidString
        let client = EvClient(
            endpoint: Endpoint(baseURL: URL(string: "http://fixture.test")!, token: ""),
            clientName: name,
            configuration: config
        )
        let info = try JSONDecoder().decode(
            SessionInfo.self,
            from: Data(#"{"id":"fixture","incarnation":"one","cwd":"/work"}"#.utf8)
        )
        let model = SessionModel(client: client, id: info.id, info: info)
        return (model, name)
    }

    private func window(_ view: some View) throws -> UIWindow {
        let scene = try #require(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.rootViewController = UIHostingController(rootView: view)
        window.isHidden = false
        return window
    }

    private func scroll(in view: UIView) -> UIScrollView? {
        if let scroll = view as? UIScrollView {
            return scroll
        }
        for child in view.subviews {
            if let scroll = scroll(in: child) {
                return scroll
            }
        }
        return nil
    }

    @Test func aHeldTileLeavesAndOnlyVisibleSiblingsLoad() async throws {
        let (model, name) = try owner()
        let text = (["![held](held.png)"] + (1 ..< 24).map { "![Chart](chart\($0).png)" }).joined(separator: " ")
        let window = try window(ScrollView { LazyVStack {
            FeedLineRow(line: FeedLine(id: "many", gap: 0, content: .prose(.paragraph(text))), model: model)
        } }.frame(width: 200, height: 100))
        defer { window.isHidden = true; window.rootViewController = nil }
        func paths() -> [String] {
            ChartProtocol.visits.withLock { $0[name, default: []] }.compactMap {
                URLComponents(url: $0, resolvingAgainstBaseURL: false)?.queryItems?.first { $0.name == "path" }?.value
            }
        }
        try await Task.sleep(for: .milliseconds(500))
        #expect(paths() == ["held.png"])
        let scroll = try #require(scroll(in: window))
        scroll.setContentOffset(CGPoint(x: 0, y: 190), animated: false)
        try await Task.sleep(for: .milliseconds(500))
        #expect(ChartProtocol.cancelled.withLock { $0.contains(name) })
        #expect(paths() == ["held.png", "chart1.png"])
        scroll.setContentOffset(.zero, animated: false)
        try await Task.sleep(for: .milliseconds(500))
        #expect(paths() == ["held.png", "chart1.png", "held.png"])
    }

    @Test func finishedRowsAskOnlyTheirOwner() async throws {
        let (model, name) = try owner()
        let syntax = "![Chart](/work/chart.png)"
        let long = String(repeating: "Synthetic sentence. ", count: 100) + syntax
        var transcript = Transcript()
        let json = #"{"seq":1,"type":"message","message":{"role":"assistant","text":"\#(long)"}}"#
        try transcript.apply(JSONDecoder().decode(Event.self, from: Data(json.utf8)))
        let lines = FeedLine.lines(of: transcript.blocks)
        let last = try #require(lines.last)
        guard case .imageText = last.content, case .text = lines.first?.content else {
            Issue.record("Expected ordinary text followed by an image-bearing split row")
            return
        }
        let window = try window(ScrollView { VStack {
            FeedLineRow(line: FeedLine(id: "short", gap: 0, content: .prose(.paragraph(syntax))), model: model)
            FeedLineRow(line: last, model: model)
            FeedLineRow(
                line: FeedLine(id: "code", gap: 0, content: .prose(.code(language: "", text: syntax))),
                model: model
            )
            MarkdownText(source: syntax, streaming: true)
        } })
        defer { window.isHidden = true }
        for _ in 0 ..< 100 {
            if ChartProtocol.visits.withLock({ $0[name, default: []].count }) >= 2 {
                break
            }
            try await Task.sleep(for: .milliseconds(30))
        }
        try await Task.sleep(for: .milliseconds(150))
        let visits = ChartProtocol.visits.withLock { $0[name, default: []] }
        #expect(visits.count == 2)
        #expect(visits.allSatisfy { $0.path == "/v1/sessions/fixture/document/image" })
    }
}
