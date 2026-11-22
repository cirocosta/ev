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
    let fence = String(repeating: "`", count: 3)
    let docs = [
        "# Plan\n\nFirst we read.\n\n- one\n- two\n\n  - nested\n\nThen:\n\n"
            + "\(fence)swift\nlet a = 1\n\nlet b = 2\n\(fence)\n\nDone.",
        "1. Retry\n\n2. Replay\n\n> a quote\n\n> more\n\n---\n\nend",
        "Para one\nstill one\n\n\n\nPara two with `code`\n\n| a | b |\n| - | - |\n| 1 | 2 |\n\nlast",
        // tildes do not close a fence of backticks: the blank line after
        // them is still inside the code.
        "\(fence)\n~~~\n\nhello\n\(fence)\n\nafter",
        "~~~\ntext\n\nmore\n~~~\n\nend",
    ]
    for doc in docs {
        // every moment of a stream: each prefix, as tokens would leave it,
        // through one parser as a stream would use it, and through a new one.
        var stream = GrowingMarkdown()
        for end in doc.indices + [doc.endIndex] {
            let prefix = String(doc[..<end])
            let whole = MarkdownBlock.parse(prefix)
            let grown = stream.blocks(of: prefix)
            #expect(grown.blocks == whole, "stream at \(prefix.debugDescription)")
            #expect(grown.settled <= whole.count)
            var fresh = GrowingMarkdown()
            #expect(fresh.blocks(of: prefix).blocks == whole, "fresh at \(prefix.debugDescription)")
        }
    }
}

@Test func growingTextStartsOverWhenItIsNotAPrefix() {
    var stream = GrowingMarkdown()
    _ = stream.blocks(of: "one\n\ntwo\n\nthree")
    #expect(stream.blocks(of: "other\n\ntext").blocks == MarkdownBlock.parse("other\n\ntext"))
}

/// Lines of pipes under a ruled header are a table, cell by cell; without
/// the rule they stay the text they are.
@Test func pipesUnderARuledHeaderAreATable() {
    let source = """
    Findings:

    | # | Evidence | Change |
    |---|:--|--:|
    | 1 | `a | b` stays one cell | Rename \\| keep |
    | 2 | short |
    | 3 | too | many | cells |

    After.
    """
    let blocks = MarkdownBlock.parse(source)
    #expect(blocks.count == 3)
    guard case let .table(header, rows, first) = blocks[1] else {
        Issue.record("no table: \(blocks)")
        return
    }
    #expect(first)
    #expect(header == ["#", "Evidence", "Change"])
    #expect(rows == [
        ["1", "`a | b` stays one cell", "Rename | keep"],
        ["2", "short", ""],
        ["3", "too", "many"],
    ])
    #expect(blocks[2] == .paragraph("After."))

    // no rule under the first line: not a table.
    #expect(MarkdownBlock.parse("| a | b |\n| c | d |") == [.paragraph("| a | b |\n| c | d |")])
    // a table still being written is text until its rule arrives.
    #expect(MarkdownBlock.parse("| a | b |") == [.paragraph("| a | b |")])
    #expect(MarkdownBlock.parse("| a | b |\n|---|---|") == [.table(header: ["a", "b"], rows: [], first: true)])
}
