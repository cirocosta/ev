@testable import EvKit
import Testing

@Test func markdownBlocks() {
    let blocks = MarkdownBlock.parse("""
    # Findings

    Two issues, ranked.

    1. **Retry** repeats work.
       It needs one id.
    2. Replay blocks.
    - a bullet
      - nested

    > a quote
    ---
    ```swift
    let x = 1
    ```
    """)
    #expect(blocks == [
        .heading(1, "Findings"),
        .paragraph("Two issues, ranked."),
        .list([
            .init(marker: "1.", text: "**Retry** repeats work. It needs one id.", depth: 0),
            .init(marker: "2.", text: "Replay blocks.", depth: 0),
            .init(marker: "•", text: "a bullet", depth: 0),
            .init(marker: "•", text: "nested", depth: 1),
        ]),
        .quote("a quote"),
        .rule,
        .code(language: "swift", text: "let x = 1"),
    ])
}

@Test func unclosedFenceKeepsItsCode() {
    // a model mid-stream has opened a fence it has not closed yet.
    #expect(MarkdownBlock.parse("```\nstill streaming") == [.code(language: "", text: "still streaming")])
}

@Test func hashWithoutSpaceIsText() {
    #expect(MarkdownBlock.parse("#1254 is a PR") == [.paragraph("#1254 is a PR")])
}

@Test func cachedParseMatchesParse() {
    let text = "# A\n\n- b\n- c"
    #expect(MarkdownBlock.cached(text) == MarkdownBlock.parse(text))
    #expect(MarkdownBlock.cached(text) == MarkdownBlock.parse(text))
}

@Test func quoteBeforeListKeepsItsPlace() {
    #expect(MarkdownBlock.parse("> note\n- task") == [
        .quote("note"),
        .list([.init(marker: "•", text: "task", depth: 0)]),
    ])
}

@Test func growingTextParsesAsAWhole() {
    let docs = [
        "# Plan\n\nFirst we read.\n\n- one\n- two\n\n  - nested\n\nThen:\n\n"
            + "```swift\nlet a = 1\n\nlet b = 2\n```\n\nDone.",
        "1. Retry\n\n2. Replay\n\n> a quote\n\n> more\n\n---\n\nend",
        "Para one\nstill one\n\n\n\nPara two with `code`\n\n| a | b |\n| - | - |\n| 1 | 2 |\n\nlast",
    ]
    for doc in docs {
        // every moment of a stream: each prefix, as tokens would leave it.
        for end in doc.indices + [doc.endIndex] {
            let prefix = String(doc[..<end])
            #expect(MarkdownBlock.growing(prefix) == MarkdownBlock.parse(prefix), "\(prefix.debugDescription)")
        }
    }
}
