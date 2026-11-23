@testable import EvKit
import Foundation
import Testing

@Test func visualLocatorsUseRecordedUTF8Offsets() throws {
    let fixture = fixtures.deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent().appendingPathComponent("ev-server/tests/fixtures/visual-preview.md")
    let markdown = try String(contentsOf: fixture, encoding: .utf8)
    let blocks = MarkdownBlock.parse(markdown)
    let visuals = try blocks.compactMap { block -> String? in
        guard case let .visual(language, text, offset) = block else { return nil }
        let tail = try #require(String(bytes: markdown.utf8.dropFirst(offset), encoding: .utf8))
        #expect(tail.first == "~" || tail.first == "`") // never the indentation
        let marker = tail.prefix(while: { !$0.isNewline })
        let firstLine = text.prefix(while: { !$0.isNewline }).prefix(12)
        return "\(language):\(marker):\(firstLine)"
    }
    #expect(visuals == [
        "svg:~~~SVG diagram:<svg xmlns=\"",
        "mermaid:````mermaid:flowchart LR",
        "mermaid:```mermaid:pie",
    ])
    #expect(blocks.contains(.code(language: "sh", text: "printf 'not a visual'")))
    #expect(blocks.last == .code(language: "svg", text: "unclosed\n"))
    #expect(MarkdownBlock.parse("```mermaid\nflowchart LR\nFixed --> Now\n```") == [
        .visual(language: "mermaid", text: "flowchart LR\nFixed --> Now", offset: 0),
    ])
}

@Test func fetchVisualPreviewChecksWireResponse() async throws {
    let configuration = URLSessionConfiguration.ephemeral
    configuration.protocolClasses = [PreviewStub.self]
    let endpoint = try Endpoint(baseURL: #require(URL(string: "http://ev.example")), token: "preview-token")
    let client = EvClient(endpoint: endpoint, clientName: "ios-test", configuration: configuration)
    let locator = VisualPreviewLocator(session: "demo", sequence: 184, offset: 42, size: .detail, theme: .light)
    let preview = try await client.visualPreview(locator)
    #expect(preview.data == PreviewStub.png)
    #expect(preview.width == 1)
    #expect(preview.height == 1)

    let missing = VisualPreviewLocator(session: "demo", sequence: 185, offset: 42, size: .detail, theme: .light)
    do {
        _ = try await client.visualPreview(missing)
        Issue.record("missing preview returned PNG")
    } catch let error as EvError {
        #expect(error.status == 404)
        #expect(error.code == "not_found")
    }
}

@Test func previewRejectsNonPNGAndOversizedDimensions() {
    #expect(throws: EvError.self) { try PreviewPNG(PreviewStub.png, mime: "text/html", maxSide: 512) }
    #expect(throws: EvError.self) { try PreviewPNG(Data(repeating: 0, count: 33), mime: "image/png", maxSide: 512) }
    var huge = PreviewStub.png
    huge[18] = 8
    let oversized = huge
    #expect(throws: EvError.self) { try PreviewPNG(oversized, mime: "image/png", maxSide: 512) }
}

private final class PreviewStub: URLProtocol, @unchecked Sendable {
    static let png = Data(base64Encoded:
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aL1sAAAAASUVORK5CYII="
    )!

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let url = request.url, let query = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems,
              request.httpMethod == "GET", request.value(forHTTPHeaderField: "Accept") == "image/png",
              request.value(forHTTPHeaderField: "Authorization") == "Bearer preview-token",
              url.path == "/v1/sessions/demo/visual-preview",
              query.contains(.init(name: "offset", value: "42")), query.contains(.init(name: "size", value: "detail")),
              query.contains(.init(name: "theme", value: "light"))
        else {
            client?.urlProtocol(self, didFailWithError: URLError(.badURL))
            return
        }
        let found = query.contains(.init(name: "seq", value: "184"))
        let response = HTTPURLResponse(
            url: url, statusCode: found ? 200 : 404, httpVersion: nil,
            headerFields: ["Content-Type": found ? "image/png" : "application/json"]
        )!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: found ? Self.png : Data(#"{"code":"not_found"}"#.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}
