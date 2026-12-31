@testable import EvKit
import Foundation
import Testing

@Test func githubPreviewRecognizesOnlyCanonicalHTMLImageTokens() throws {
    let src = "https://github.com/user-attachments/assets/A"
    let tag = "<img width=\"464\" height=\"120\" alt=\"image\" src=\"\(src)\" />"
    let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
    func parts(_ source: String) throws -> [GitHubImagePart] {
        try GitHubImagePart.split(GitHubImageAsset.recognizingHTML(in: AttributedString(
            markdown: source,
            options: options
        )))
    }
    let url = try #require(URL(string: src))
    #expect(try parts(tag) == [.image(url, label: "image")])
    #expect(try parts("<img src=\"\(src)\">") == [.image(url, label: "")])
    for inert in [
        "`\(tag)`",
        "\\\(tag)",
        "<!-- \(tag) -->",
        "<img src=\"\(src)?x\">",
        "<img src=\"https://example.com/a\">",
        "<img src=\"\(src)\" onerror=\"x\">",
        "<img src=\"\(src)\" src=\"\(src)\">",
        "<img src=\"\(src)\" width=\"50%\">",
    ] {
        #expect(try GitHubImagePart.selectors(in: parts(inert)).isEmpty)
    }
}

@Test func githubPreviewPreservesProseOnBothSides() throws {
    let url = try #require(URL(string: "https://github.com/user-attachments/assets/A"))
    let text = try AttributedString(markdown: "before ![Photo](\(url)) after")
    let parts = GitHubImagePart.split(text)
    guard parts.count == 3, case let .prose(before) = parts[0],
          case let .image(destination, label) = parts[1], case let .prose(after) = parts[2]
    else {
        Issue.record("Expected prose, image, prose")
        return
    }
    #expect(String(before.characters) == "before ")
    #expect(String(after.characters) == " after")
    #expect(destination == url)
    #expect(label == "Photo")
}

@Test func githubClosedDisclosureProducesNoPreviewSelectors() throws {
    let source = "<details>\n<summary>Hidden</summary>\n<img src=\"https://github.com/user-attachments/assets/A\">\n</details>"
    let blocks = GitHubMarkdownBlock.cached(source)
    let parts = try GitHubImagePart.visibleProse(in: blocks).flatMap {
        try GitHubImagePart.split(AttributedString(markdown: $0))
    }
    #expect(GitHubImagePart.selectors(in: parts).isEmpty)
    guard case let .disclosure(_, child, false)? = blocks.first else {
        Issue.record("Expected a closed disclosure")
        return
    }
    let opened = try GitHubImagePart.visibleProse(in: GitHubMarkdownBlock.cached(child)).flatMap {
        let text = try AttributedString(
            markdown: $0,
            options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        )
        return GitHubImagePart.split(GitHubImageAsset.recognizingHTML(in: text))
    }
    #expect(GitHubImagePart.selectors(in: opened + opened) == ["A"], "Child: \(child); parts: \(opened)")
}

@Test func githubPreviewTruncatedFenceStaysInert() {
    let root = "https://github.com/user-attachments/assets/"
    let body = (["![Shown](\(root)A)", "```html", "<img src=\"\(root)B\">", "![Inert](\(root)C)"]
        + Array(repeating: "context", count: 14) + ["```"]).joined(separator: "\n")
    let excerpt = GitHubImageAsset.diffExcerpt(body)
    #expect(GitHubImagePart.selectors(in: GitHubImagePart.split(excerpt)) == ["A"])
    #expect(String(excerpt.characters).contains("<img src="))
}

@Test func githubPreviewSelectorsUseTheAttributedDiffExcerpt() throws {
    let root = "https://github.com/user-attachments/assets/"
    let body = (["![Shown](\(root)A)"] + Array(repeating: "context", count: 14) + ["![Hidden](\(root)B)"])
        .joined(separator: "\n")
    let excerpt = try #require(Excerpt.head(of: body, lines: 12, bytes: 1021))
    let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
    let shown = try AttributedString(markdown: excerpt, options: options)
    let full = try AttributedString(markdown: body, options: options)
    #expect(GitHubImagePart.selectors(in: GitHubImagePart.split(shown)) == ["A"])
    #expect(GitHubImagePart.selectors(in: GitHubImagePart.split(full)) == ["A", "B"])
}

@Test func githubPreviewFencesOnlyTheEditedOrRemovedInlineComment() {
    let live = [1: "unchanged", 2: "new"]
    #expect(GitHubImageProof.currentRevision("unchanged", id: 1, live: live) == "unchanged")
    #expect(GitHubImageProof.currentRevision("old", id: 2, live: live) == nil)
    #expect(GitHubImageProof.currentRevision("new", id: 2, live: live) == "new")
    #expect(GitHubImageProof.currentRevision("removed", id: 3, live: live) == nil)
}

@Test func githubPreviewRejectsResponsesFromEarlierRefreshes() throws {
    let held = try GitHub.decoder.decode(
        GitHubImageBatch.self,
        from: Data(#"{"revision":"body-1","generation":"account-1","viewer_login":"same-login","images":[]}"#.utf8)
    )
    #expect(held.matches(.init(revision: "body-1", generation: "account-1")))
    #expect(!held.matches(.init(revision: "body-1", generation: "account-2")))
    #expect(!held.matches(.init(revision: "body-2", generation: "account-1")))
    let legacy = try GitHub.decoder.decode(
        GitHubImageBatch.self,
        from: Data(#"{"revision":"body-1","images":[]}"#.utf8)
    )
    #expect(!legacy.matches(.init(revision: "body-1", generation: "account-1")))
}

@Test func githubPreviewRetryAfterUsesOwnerDelay() throws {
    let now = Date(timeIntervalSince1970: 100)
    let batch = try GitHub.decoder.decode(
        GitHubImageBatch.self,
        from: Data(#"{"images":[{"id":"A","retry_after":5}]}"#.utf8)
    )
    let seconds = try #require(batch.images.first?.retryAfter)
    #expect(GitHubImageBatch.retryDate(after: seconds, now: now) == now.addingTimeInterval(5))
    #expect(GitHubImageBatch.retryDate(after: 0, now: now) == now)
    #expect(GitHubImageBatch.retryDate(after: UInt64.max, now: now) == nil)
}

@Test func githubPreviewSelectorsRejectNoncanonicalDestinations() throws {
    for suffix in ["A-123", "A%2FB", "A/B", "A?query", "A#fragment", "-A"] {
        let url = try #require(URL(string: "https://github.com/user-attachments/assets/" + suffix))
        #expect(GitHubImageAsset.id(for: url) == (suffix == "A-123" ? suffix : nil))
    }
}
