@testable import EvKit
import Testing

@Test func githubDisclosuresPreserveFollowingMarkdownAndFenceOffsets() {
    let source = """
    Before.

    <details>
    <summary> **Verification** </summary>

    - [x] Checked #17.

    </details>

    ## After

    ```mermaid
    flowchart LR
    A --> B
    ```
    """
    let offset = source.utf8.count - "```mermaid\nflowchart LR\nA --> B\n```".utf8.count
    #expect(GitHubMarkdownBlock.cached(source) == [
        .markdown(.paragraph("Before.")),
        .disclosure(summary: "**Verification**", source: "\n- [x] Checked #17.\n", initiallyExpanded: false),
        .markdown(.heading(2, "After")),
        .markdown(.visual(language: "mermaid", text: "flowchart LR\nA --> B", offset: offset)),
    ])
}

@Test func githubDisclosuresKeepNestedSourceForExpansion() throws {
    let source = """
    <DETAILS OPEN>
    <summary>Outer</summary>

    Start.

    <details>
    <summary>Inner</summary>

    Inside.

    </details>

    End.

    </DETAILS>
    """
    let blocks = GitHubMarkdownBlock.cached(source)
    #expect(blocks.count == 1)
    guard case let .disclosure(label, body, open) = try #require(blocks.first) else {
        Issue.record("Expected an outer disclosure")
        return
    }
    #expect(label == "Outer")
    #expect(open)
    #expect(GitHubMarkdownBlock.cached(body) == [
        .markdown(.paragraph("Start.")),
        .disclosure(summary: "Inner", source: "\nInside.\n", initiallyExpanded: false),
        .markdown(.paragraph("End.")),
    ])
}

@Test func githubDisclosuresHaveAnOptionalSummary() {
    #expect(GitHubMarkdownBlock.cached("<details>\r\n\r\nBody\r\n</details>") == [
        .disclosure(summary: nil, source: "\r\nBody\r", initiallyExpanded: false),
    ])
}

@Test(arguments: [
    "<details>\n<summary>Unclosed</summary>\n\nThe following heading stays in the document.\n\n# After",
    "</details>\n\n# After",
    "<details>\n\n<details class=\"other\">\n\nInside\n\n</details>\n\n</details>\n\n# After",
    "<details>\n\n<details class=\">\">\n\nInside\n\n</details>\n\n</details>\n\n# After",
    "<!--\n<details>\n<summary>Inside a comment</summary>\n</details>\n-->\n\n# After",
    "    <details>\n    <summary>Indented code</summary>\n    </details>\n\n# After",
    String(repeating: "<details open>\n", count: 9) + "Too deep\n" + String(repeating: "</details>\n", count: 9),
])
func malformedOrUnsupportedGitHubDisclosuresKeepTheOrdinaryMarkdown(_ source: String) {
    #expect(GitHubMarkdownBlock.cached(source) == MarkdownBlock.parse(source).map(GitHubMarkdownBlock.markdown))
}

@Test func githubDisclosuresShareTheFenceGrammar() {
    let sample = """
       ~~~~text
    <details>
    <summary>Literal example</summary>
    ~~~
    </details>
    ~~~~

    ````md
    <details open>
    <summary>Still literal</summary>
    ```
    </details>
    ````
    """
    let source = sample + "\n\n<details>\n<summary>Outside code</summary>\nReal body\n</details>\n\n# After"
    #expect(GitHubMarkdownBlock.cached(source) == MarkdownBlock.parse(sample).map(GitHubMarkdownBlock.markdown) + [
        .disclosure(summary: "Outside code", source: "Real body", initiallyExpanded: false),
        .markdown(.heading(1, "After")),
    ])
}

@Test func githubDisclosuresIgnoreAnInlineHTMLGroupBeforeAStandaloneGroup() {
    let inline = "<details open><summary>Inline HTML</summary></details>"
    let source = inline + "\n\n<details>\n<summary>Standalone</summary>\nBody\n</details>"
    #expect(GitHubMarkdownBlock.cached(source) == [
        .markdown(.paragraph(inline)),
        .disclosure(summary: "Standalone", source: "Body", initiallyExpanded: false),
    ])
}

@Test func githubDisclosuresReadAnAdjacentSummaryOnTheOpeningLine() {
    let source = "<details open><summary>Benchmark **fixture**</summary>\n\nCode\n\n</details>\n\nAfter"
    #expect(GitHubMarkdownBlock.cached(source) == [
        .disclosure(summary: "Benchmark **fixture**", source: "\nCode\n", initiallyExpanded: true),
        .markdown(.paragraph("After")),
    ])
}
