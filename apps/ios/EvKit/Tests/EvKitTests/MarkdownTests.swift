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
    guard case let .table(header, rows, first, widths) = blocks[1] else {
        Issue.record("no table: \(blocks)")
        return
    }
    #expect(first)
    #expect(header == ["#", "Evidence", "Change"])
    #expect(rows == [
        ["1", "`a | b` stays one cell", "Rename | keep"],
        ["2", "short"],
        ["3", "too", "many"],
    ])
    #expect(widths == [1, 22, 13])
    #expect(blocks[2] == .paragraph("After."))

    // no rule under the first line: not a table.
    #expect(MarkdownBlock.parse("| a | b |\n| c | d |") == [.paragraph("| a | b |\n| c | d |")])
    // a table still being written is text until its rule arrives.
    #expect(MarkdownBlock.parse("| a | b |") == [.paragraph("| a | b |")])
    #expect(MarkdownBlock.parse("| a | b |\n|---|---|") == [
        .table(header: ["a", "b"], rows: [], first: true, widths: [1, 1]),
    ])
}

/// A row holds the cells it was written with: a wide table of short rows
/// costs what its rows hold, not rows times columns. A blank cell between
/// two others keeps its place, and cells past the header are cut.
@Test func aSparseTableHoldsOnlyTheCellsWritten() {
    let header = (1 ... 100).map { "h\($0)" }
    let lines = ["| " + header.joined(separator: " | ") + " |", "|" + String(repeating: "---|", count: 100)]
        + (1 ... 1000).map { "| r\($0) |" }
    guard case let .table(_, rows, _, widths) = MarkdownBlock.parse(lines.joined(separator: "\n")).first else {
        Issue.record("no table")
        return
    }
    #expect(rows.count == 1000)
    #expect(rows.reduce(0) { $0 + $1.count } == 1000)
    #expect(widths.count == 100)
    #expect(widths[0] == 5)

    let mixed = MarkdownBlock.parse("| a | b | c |\n|---|---|---|\n| 1 | | 3 |\n| 1 | 2 | 3 | 4 |\n| 1 |")
    #expect(mixed == [.table(
        header: ["a", "b", "c"], rows: [["1", "", "3"], ["1", "2", "3"], ["1"]], first: true, widths: [1, 1, 1]
    )])
}

/// One long cell anywhere makes the whole table records, and a grid's
/// columns are shared out by the whole table's cells: no part of a long
/// table decides for itself.
@Test func aTableIsPlannedWhole() {
    let long = String(repeating: "x", count: TablePlan.gridCell + 1)
    let plan = { (rows: [String]) -> TablePlan? in
        let source = (["| Name | Port |", "| --- | --- |"] + rows).joined(separator: "\n")
        guard case let .table(_, _, _, widths) = MarkdownBlock.parse(source).first else { return nil }
        return TablePlan(widths: widths)
    }
    let short = ["| xps | 7448 |", "| studio | 7449 |", "| mini | 7450 |"]
    #expect(plan(short) == TablePlan(widths: [6, 4]))
    #expect(plan(short)?.isGrid == true)
    #expect(plan(short)?.weights == [8, 6])
    // the long cell in the fourth row, a later part's, as in the third.
    #expect(plan(short + ["| air | \(long) |"])?.isGrid == false)
    #expect(plan(Array(short.prefix(2)) + ["| air | \(long) |"])?.isGrid == false)
    // the widest cell of a later part widens the column of the first.
    #expect(plan(short + ["| a much longer name | 1 |"])?.weights == [20, 6])
    // a header counts, and so does the number of columns.
    #expect(!TablePlan(widths: [1, long.count]).isGrid)
    #expect(!TablePlan(widths: [1, 1, 1, 1]).isGrid)
    // a short column keeps room for its widest letters.
    #expect(TablePlan(widths: [1, 0, 24]).weights == [4, 4, 26])
    // columns fill the width between their spacing, by weight.
    #expect(TablePlan(widths: [6, 4]).columns(in: 156, spacing: 16) == [80, 60])
    #expect(TablePlan(widths: []).columns(in: 156, spacing: 16).isEmpty)
}

/// A table takes the escape of a pipe and no other: a backslash of a path,
/// of a pattern or of escaped emphasis reaches the inline text as written.
@Test func tableCellsKeepBackslashesThatAreNotThePipes() {
    let cells = MarkdownParser.cells
    #expect(cells(#"| `C:\src\ev` | Windows path |"#) == [#"`C:\src\ev`"#, "Windows path"])
    #expect(cells(#"| `\d+\.\d+` | Regex |"#) == [#"`\d+\.\d+`"#, "Regex"])
    #expect(cells(#"| \*literal\* | Plain asterisks |"#) == [#"\*literal\*"#, "Plain asterisks"])
    #expect(cells(#"| `x\|y` | Escaped table pipe |"#) == ["`x|y`", "Escaped table pipe"])
    #expect(cells(#"| Rename \| keep | b |"#) == ["Rename | keep", "b"])
    // an even run is escaped backslashes, and the pipe after it separates;
    // an odd one ends in the pipe's escape.
    #expect(cells(#"| a \\| b |"#) == [#"a \\"#, "b"])
    #expect(cells(#"| a \\\| b |"#) == [#"a \\| b"#])
    // a backslash ends a span of code as any other character does.
    #expect(cells(#"| `C:\` | b |"#) == [#"`C:\`"#, "b"])
    // an escaped backtick opens no code.
    #expect(cells(#"| a \` b | c ` d |"#) == [#"a \` b"#, "c ` d"])
}

/// Code in a cell is what a run of backticks opens and an equal run
/// closes; a pipe inside it is the cell's, one after it separates.
@Test func tableCellsMatchRunsOfBackticks() {
    let cells = MarkdownParser.cells
    #expect(cells("| ``a | b`` | Explanation |") == ["``a | b``", "Explanation"])
    #expect(cells("| ``a ` | b`` | c |") == ["``a ` | b``", "c"])
    #expect(cells("| `a | b` | `c | d` |") == ["`a | b`", "`c | d`"])
    // a backtick that nothing closes is a character.
    #expect(cells("| it`s | b |") == ["it`s", "b"])
    #expect(cells("| ``a | b` |") == ["``a", "b`"])
}

/// The issue's table, whole: as it streams and once it is settled.
@Test func tableOfPathsAndPatternsParsesAsWritten() {
    let source = #"""
    | Value | Meaning |
    | --- | --- |
    | `C:\src\ev` | Windows path |
    | `\d+\.\d+` | Regex |
    | \*literal\* | Plain asterisks |
    | `x\|y` | Escaped table pipe |
    """#
    let table = MarkdownBlock.table(header: ["Value", "Meaning"], rows: [
        [#"`C:\src\ev`"#, "Windows path"],
        [#"`\d+\.\d+`"#, "Regex"],
        [#"\*literal\*"#, "Plain asterisks"],
        ["`x|y`", "Escaped table pipe"],
    ], first: true, widths: [11, 18])
    #expect(MarkdownBlock.parse(source) == [table])
    var stream = GrowingMarkdown()
    #expect(stream.blocks(of: source).blocks == [table])
}
