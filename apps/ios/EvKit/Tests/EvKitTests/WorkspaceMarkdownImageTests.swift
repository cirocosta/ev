@testable import EvKit
import Foundation
import Testing

@Test func workspaceMarkdownImageAcceptsOnlyLocalPNGPaths() throws {
    #expect(try WorkspaceMarkdownImage
        .path(for: #require(URL(string: "plots/chart.png")), root: "/fixture/work") == "plots/chart.png")
    #expect(try WorkspaceMarkdownImage.path(
        for: #require(URL(string: "https://example.com/chart.png")),
        root: "/fixture/work"
    ) == nil)
    #expect(try WorkspaceMarkdownImage
        .path(for: #require(URL(string: "file:///tmp/chart.png")), root: "/fixture/work") == nil)
    #expect(try WorkspaceMarkdownImage.path(for: #require(URL(string: "chart.jpg")), root: "/fixture/work") == nil)
}

@Test func absoluteWorkspaceImageUsesServerRelativePath() throws {
    let url = try #require(URL(string: "/fixture/work/chart.png"))
    #expect(WorkspaceMarkdownImage.path(for: url, root: "/fixture/work") == "chart.png")
}

@Test func workspaceImageRequestIsOwnerAndRootScoped() async throws {
    let root = "/synthetic/work"
    let destination = try #require(URL(string: root + "/chart.png"))
    for status in [403, 404, 409] {
        let owner = ServerStub.client { _, _ in .init(status: status) }
        await #expect(throws: EvError.self) { try await owner.workspacePNG(
            session: "fixture",
            root: root,
            destination: destination
        ) }
        let request = try #require(ServerStub.requests(of: owner).onlyRequest)
        #expect(request.url?.path == "/v1/sessions/fixture/document/image")
        #expect(request.url?.query == "path=chart.png&expected_root=/synthetic/work")
    }
    for rejected in [
        "/synthetic/worker/x.png",
        "/else/x.png",
        "../x.png",
        "%2E%2E/x.png",
        "//host/x.png",
        "a/.git/x.png",
    ] {
        #expect(try WorkspaceMarkdownImage.path(for: #require(URL(string: rejected)), root: root) == nil)
    }
}

private extension Array { var onlyRequest: Element? {
    count == 1 ? first : nil
} }
