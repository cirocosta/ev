@testable import ev
import EvKit
import Foundation
import Testing

struct GitHubMarkdownTests {
    private let repo = GitHub.Repository(owner: "acme", name: "checkout")
    private let host = "https://git.example:8443"

    @Test func referencesRespectTheWebOriginAndInlineMarkup() {
        let source = "🧾 Follow **#17** and acme/payments#9; keep `#18`, C#19, #20suffix, and [#21](https://other.test)."
        let result = MarkdownText.styled(source, gitHub: context(number: 24))

        #expect(links(result) == [
            "#17": "\(host)/acme/checkout/issues/17",
            "acme/payments#9": "\(host)/acme/payments/issues/9",
            "#21": "https://other.test",
        ])
        #expect(result.runs.contains {
            $0.link != nil && $0.inlinePresentationIntent?.contains(.stronglyEmphasized) == true
        })
    }

    @Test func explicitLinksResolveAgainstEachPageAndStayOnWebSchemes() {
        let source = "[section](#notes) [guide](../blob/main/guide.md) [unsafe](javascript:alert%281%29)"
        let first = MarkdownText.styled(source, gitHub: context(number: 24))
        let second = MarkdownText.styled(source, gitHub: context(number: 25))
        let withoutBase = MarkdownText.styled(source, gitHub: context(number: 24, valid: false))

        #expect(links(first) == [
            "section": "\(host)/acme/checkout/issues/24#notes",
            "guide": "\(host)/acme/checkout/blob/main/guide.md",
        ])
        #expect(links(second)["section"] == "\(host)/acme/checkout/issues/25#notes")
        #expect(links(withoutBase).isEmpty)
        #expect(String(first.characters).hasSuffix("unsafe"))
    }

    @Test func discussionLinksSurviveBothCacheOrders() {
        for order in [[24, 25], [25, 24]] {
            let source = "\(UUID()) [section](#notes)"
            for number in order + order {
                let result = MarkdownText.styled(source, gitHub: context(number: number))
                #expect(links(result)["section"] == "\(host)/acme/checkout/issues/\(number)#notes")
            }
        }
    }

    @Test func discussionRetriesFailedParsingAndQuestionsCacheTheLiteral() {
        let source = "**fallback** #313 \(UUID())"
        let gitHub = context(number: 24)
        let failed = Inline.styled(source, cache: true, gitHub: gitHub) { _, _ in throw CocoaError(.coderReadCorrupt) }
        #expect(failed == AttributedString(source))
        let retry = MarkdownText.styled(source, gitHub: gitHub)
        #expect(links(retry)["#313"] == "\(host)/acme/checkout/issues/313")

        let question = inlineMarkdown(source) { _ in throw CocoaError(.coderReadCorrupt) }
        #expect(question == failed)
        #expect(inlineMarkdown(source) == failed)
        #expect(String(MarkdownText.styled(source).characters).hasPrefix("fallback #313"))
    }

    @Test func unsettledProseBypassesCacheInBothDirections() {
        let source = "growing *prefix* \(UUID())"
        let prefix = Inline.styled(source, cache: false) { _, _ in AttributedString("live") }
        #expect(prefix == AttributedString("live"))
        let finished = MarkdownText.styled(source)
        #expect(String(finished.characters).hasPrefix("growing prefix"))
        let repeated = Inline.styled(source, cache: false) { _, _ in AttributedString("live again") }
        #expect(repeated == AttributedString("live again"))
        #expect(MarkdownText.styled(source) == finished)
    }

    @Test func tasksKeepLiteralBracketedText() {
        #expect(GitHubMarkdown.task("[X] Reviewed #24")?.checked == true)
        #expect(GitHubMarkdown.task("[ ]  Send the PR")?.label == "Send the PR")
        #expect(GitHubMarkdown.task("[x]ylophone") == nil)
        #expect(GitHubMarkdown.task(#"\[x] literal"#) == nil)
        #expect(GitHubMarkdown.task("`[x]` code") == nil)
    }

    @Test func taskMarkersAcceptWhitespaceAfterTheBulletAndInsideTheBrackets() throws {
        let blocks = MarkdownBlock.parse("-  [x] Done\n- [\t] Later")
        guard case let .list(items) = try #require(blocks.first) else {
            Issue.record("Expected list items")
            return
        }
        #expect(items.count == 2)
        #expect(items.map { GitHubMarkdown.task($0.text)?.checked } == [true, false])
        #expect(items.map { GitHubMarkdown.task($0.text)?.label } == ["Done", "Later"])
    }

    private func context(number: Int, valid: Bool = true) -> GitHubMarkdown {
        GitHubMarkdown(
            address: "\(host)/acme/\(valid ? "checkout" : "different")/issues/\(number)",
            repository: repo, kind: .issue, number: number
        )
    }

    private func links(_ text: AttributedString) -> [String: String] {
        var result: [String: String] = [:]
        for run in text.runs {
            if let url = run.link {
                result[String(text[run.range].characters)] = url.absoluteString
            }
        }
        return result
    }
}

@Test func githubDisclosureIdentitySurvivesEditsAndDistinguishesAmbiguousSummaries() {
    let unique = "<details><summary>Verification</summary>\nOld body\n</details>"
    let revised = unique.replacingOccurrences(of: "Old body", with: "New body")
    #expect(GitHubMarkdownRow.rows(unique).map(\.id) == GitHubMarkdownRow.rows(revised).map(\.id))

    let a = "<details><summary>Logs</summary>\nA\n</details>"
    let b = "<details><summary>Logs</summary>\nB\n</details>"
    let original = GitHubMarkdownRow.rows(a + "\n\n" + b).map(\.id)
    let reordered = GitHubMarkdownRow.rows(b + "\n\n" + a).map(\.id)
    #expect(original.count == 2)
    #expect(reordered == Array(original.reversed()))
}
