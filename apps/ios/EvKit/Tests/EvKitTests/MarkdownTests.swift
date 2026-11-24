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
        // tables: a grid that a long cell makes records, a row wider and
        // one narrower than the header, pipes with no rule under them,
        // and a table cut short by text.
        "| a | b |\n| :-: | --- |\n| 1 | 2 | 3 |\n| x |\n| \(String(repeating: "y", count: 30)) | z |\nafter",
        "| a | b | c | d |\n| - | - | - | - |\n| 1 | 2 |\n\n| no | rule |\n| here |\n> quote",
        "|\n| - |\n|\n\n| a |\n|\n| - |",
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

/// A fence that stays open is never at rest, yet each line of it is
/// parsed once as it grows, not again with every token after it: 1,024
/// lines of code streamed a line at a time, or a few bytes at a time.
@Test(arguments: [0, 7])
func aGrowingFenceParsesEachLineOnce(step: Int) {
    let fence = String(repeating: "`", count: 3)
    var source = "Intro.\n\n\(fence)swift\n"
    let code = (1 ... 1024).map { "let line\($0) = \($0) // a line of code\n" }.joined()
    var stream = GrowingMarkdown()
    var calls = 0
    var at = code.startIndex
    while at < code.endIndex {
        let end = step == 0
            ? code[at...].firstIndex(of: "\n").map(code.index(after:)) ?? code.endIndex
            : code.index(at, offsetBy: step, limitedBy: code.endIndex) ?? code.endIndex
        source += code[at ..< end]
        at = end
        _ = stream.blocks(of: source)
        calls += 1
    }
    // a line once when it is whole, and the unfinished one once a call.
    #expect(stream.parsed <= 1024 + 4 + calls, "\(stream.parsed) lines for \(calls) calls")
    #expect(stream.blocks(of: source).blocks == MarkdownBlock.parse(source))
}

/// A table that is still being written is split into cells a line at a
/// time, each line once when it is whole and the unfinished one once a
/// call: 500 rows streamed a row at a time, or a few bytes at a time.
/// Splitting all its lines again with each call was 126,000 splits for
/// the rows. Its blocks are the one-shot parse's along the way and at
/// the end, a grid until a long cell makes it records.
@Test(arguments: [0, 5])
func aGrowingTableSplitsEachLineOnce(step: Int) {
    var source = "Intro.\n\n| Name | Port |\n| --- | --- |\n"
    let rows = (1 ... 500).map { "| host\($0) | \($0 == 400 ? String(repeating: "p", count: 30) : "\($0)") |\n" }
    let table = rows.joined()
    var stream = GrowingMarkdown()
    var calls = 0
    var at = table.startIndex
    while at < table.endIndex {
        let end = step == 0
            ? table[at...].firstIndex(of: "\n").map(table.index(after:)) ?? table.endIndex
            : table.index(at, offsetBy: step, limitedBy: table.endIndex) ?? table.endIndex
        source += table[at ..< end]
        at = end
        let grown = stream.blocks(of: source).blocks
        calls += 1
        if calls % 97 == 0 {
            #expect(grown == MarkdownBlock.parse(source), "at \(calls) calls")
        }
    }
    #expect(stream.scanned <= 2 + 500 + calls, "\(stream.scanned) lines split for \(calls) calls")
    #expect(stream.blocks(of: source).blocks == MarkdownBlock.parse(source))
    source += "\nafter"
    #expect(stream.blocks(of: source).blocks == MarkdownBlock.parse(source))
}

/// A source that is not the one the parse grew from is parsed anew, from
/// where the two part, inside an open fence as well.
@Test func aGrowingFenceStartsOverWhenTheSourceChanges() {
    let fence = String(repeating: "`", count: 3)
    var stream = GrowingMarkdown()
    let first = "Intro.\n\n\(fence)\na\nb\nc\n"
    _ = stream.blocks(of: first)
    for other in [
        "Intro.\n\n\(fence)\na\nX\nc\nd",
        "Intro.\n\n\(fence)\na",
        "Intro.",
        "",
        first + "d\n\(fence)\n\nafter",
    ] {
        #expect(stream.blocks(of: other).blocks == MarkdownBlock.parse(other), "\(other.debugDescription)")
    }
}

/// A streamed answer in an open fence: 128 KiB of whole lines, then 512
/// reads that each add a character to the line still being written,
/// each source a buffer of its own. A read walks none of the text before
/// it: not to compare it, which the stream's number vouches for, nor to
/// copy the fence for a line past what a reader shows of it. Those reads
/// were 64 MiB of comparing and as much of copying. When the fence
/// closes, the blocks are the one-shot parse's.
@Test func aStreamedFenceWalksOnlyWhatIsNew() throws {
    let fence = String(repeating: "`", count: 3)
    var text = "Intro.\n\n\(fence)swift\n"
    while text.utf8.count < 128 << 10 {
        text += "let line = \(text.utf8.count) // a line of code\n"
    }
    var stream = GrowingMarkdown(shown: 4096)
    _ = stream.blocks(of: text, stream: 1)
    let before = stream.walked
    for _ in 0 ..< 512 {
        text += "x"
        // swiftlint:disable:next optional_data_string_conversion
        let distinct = String(decoding: Array(text.utf8), as: UTF8.self)
        _ = stream.blocks(of: distinct, stream: 1)
    }
    #expect(stream.walked - before == 0, "\(stream.walked - before) bytes walked")
    // the line nobody sees is left out; the lines before it are all there.
    let whole = try String(text[..<#require(text.lastIndex(of: "\n"))])
    #expect(stream.blocks(of: text, stream: 1).blocks == MarkdownBlock.parse(whole))
    text += "\n\(fence)\n\nafter"
    #expect(stream.blocks(of: text, stream: 1).blocks == MarkdownBlock.parse(text))
}

/// A stream that starts over under a new number is compared again: what
/// it grew from is not trusted, and a text that is not that is parsed
/// anew. A fence shorter than what a reader shows keeps its last line.
@Test func aNewStreamNumberIsComparedAgain() {
    let fence = String(repeating: "`", count: 3)
    var stream = GrowingMarkdown(shown: 4096)
    _ = stream.blocks(of: "Intro.\n\n\(fence)\na\nb\n", stream: 1)
    let other = "Other.\n\n\(fence)\na\nX"
    #expect(stream.blocks(of: other, stream: 2).blocks == MarkdownBlock.parse(other))
    #expect(stream.blocks(of: other + "Y", stream: 2).blocks == MarkdownBlock.parse(other + "Y"))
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
    guard case let .table(header, rows, first, plan) = blocks[1] else {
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
    #expect(plan == TablePlan(widths: [1, 22, 13]))
    #expect(blocks[2] == .paragraph("After."))

    // no rule under the first line: not a table.
    #expect(MarkdownBlock.parse("| a | b |\n| c | d |") == [.paragraph("| a | b |\n| c | d |")])
    // a table still being written is text until its rule arrives.
    #expect(MarkdownBlock.parse("| a | b |") == [.paragraph("| a | b |")])
    #expect(MarkdownBlock.parse("| a | b |\n|---|---|") == [
        .table(header: ["a", "b"], rows: [], first: true, plan: TablePlan(widths: [1, 1])),
    ])
}

/// A row holds the cells it was written with: a wide table of short rows
/// costs what its rows hold, not rows times columns. A blank cell between
/// two others keeps its place, and cells past the header are cut.
@Test func aSparseTableHoldsOnlyTheCellsWritten() {
    let header = (1 ... 100).map { "h\($0)" }
    let lines = ["| " + header.joined(separator: " | ") + " |", "|" + String(repeating: "---|", count: 100)]
        + (1 ... 1000).map { "| r\($0) |" }
    guard case let .table(header, rows, _, plan) = MarkdownBlock.parse(lines.joined(separator: "\n")).first else {
        Issue.record("no table")
        return
    }
    #expect(rows.count == 1000)
    #expect(rows.reduce(0) { $0 + $1.count } == 1000)
    // records, decided by the header alone: no cell is weighed, and no
    // column has a weight that nothing lays out.
    #expect(!plan.isGrid)
    #expect(plan.weights.isEmpty)
    #expect(TablePlan.measured(header: header, rows: rows).weighed == 0)

    let mixed = MarkdownBlock.parse("| a | b | c |\n|---|---|---|\n| 1 | | 3 |\n| 1 | 2 | 3 | 4 |\n| 1 |")
    #expect(mixed == [.table(
        header: ["a", "b", "c"], rows: [["1", "", "3"], ["1", "2", "3"], ["1"]], first: true,
        plan: TablePlan(widths: [1, 1, 1])
    )])
}

/// A grid is weighed once, where it is parsed, and no further than its
/// first cell too long for one: then it is records.
@Test func aTableIsWeighedUntilItIsRecords() {
    let rows = (1 ... 1000).map { ["r\($0)", "x"] }
    let grid = TablePlan.measured(header: ["a", "b"], rows: rows)
    // "r1000" and "x", with room for a short cell's widest letters.
    #expect(grid.plan.isGrid && grid.plan.weights == [7, 4])
    #expect(grid.weighed == 2 + 2000)
    let long = [["one", String(repeating: "y", count: 10000)]] + rows
    let records = TablePlan.measured(header: ["a", "b"], rows: long)
    #expect(!records.plan.isGrid && records.plan.weights.isEmpty)
    #expect(records.weighed == 4)
}

/// One long cell anywhere makes the whole table records, and a grid's
/// columns are shared out by the whole table's cells: no part of a long
/// table decides for itself.
@Test func aTableIsPlannedWhole() {
    let long = String(repeating: "x", count: TablePlan.gridCell + 1)
    let plan = { (rows: [String]) -> TablePlan? in
        let source = (["| Name | Port |", "| --- | --- |"] + rows).joined(separator: "\n")
        guard case let .table(_, _, _, plan) = MarkdownBlock.parse(source).first else { return nil }
        return plan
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
    #expect(TablePlan(header: ["a", "b", "c", "d"], rows: [["1"]]) == TablePlan(widths: [1, long.count]))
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
    // a run that nothing closes, before and after code that is closed.
    #expect(cells("| ```a | `b|c` | ``d |") == ["```a", "`b|c`", "``d"])
    #expect(cells("| `a | ``b | c` | d |") == ["`a | ``b | c`", "d"])
    #expect(cells(#"| \``a | b` | ``c |"#) == [#"\``a | b`"#, "``c"])
}

/// A run of backticks that nothing closes is looked for once to the
/// end of its row: another of the same width, or of a width already
/// seen missing, is not looked for again. A row of 74 KiB with a few
/// dozen of them is read a few times over, not once for each.
@Test func unclosedBackticksAreLookedForOnce() {
    let filler = String(repeating: "word | ", count: 180)
    let row = "| " + (1 ... 60).map { String(repeating: "`", count: $0) + " " + filler }.joined() + " |"
    #expect(row.utf8.count > 74 << 10)
    let (cells, examined) = MarkdownParser.measuredCells(row)
    let count = row.count
    #expect(examined <= 3 * count, "\(examined) of \(count)")
    // each run is its own characters, and every pipe separates.
    #expect(cells.count == 1 + 60 * 180)
    #expect(cells.joined().filter { $0 == "`" }.count == (1 ... 60).reduce(0, +))
}

/// The cells of a row as a search from every opener to the end of the
/// row cuts them: what the parser skips must change none.
private func searched(_ line: String) -> [String] {
    let chars = Array(line)
    var (out, cell, i) = ([String](), "", 0)
    while i < chars.count {
        if chars[i] == "\\", i + 1 < chars.count {
            cell += chars[i + 1] == "|" ? "|" : String(chars[i ... i + 1])
            i += 2
        } else if chars[i] == "`" {
            var open = i
            while open < chars.count, chars[open] == "`" {
                open += 1
            }
            var (close, run) = (Int?.none, 0)
            for j in open ... chars.count {
                if j < chars.count, chars[j] == "`" {
                    run += 1
                } else if run == open - i {
                    close = j
                    break
                } else {
                    run = 0
                }
            }
            let end = close ?? open
            cell += String(chars[i ..< end]).replacingOccurrences(of: "\\|", with: close == nil ? "\\|" : "|")
            i = end
        } else if chars[i] == "|" {
            out.append(cell.trimmingCharacters(in: .whitespaces))
            (cell, i) = ("", i + 1)
        } else {
            cell.append(chars[i])
            i += 1
        }
    }
    out.append(cell.trimmingCharacters(in: .whitespaces))
    if out.first == "" {
        out.removeFirst()
    }
    if out.last == "" {
        out.removeLast()
    }
    return out
}

/// Rows of backticks, pipes and escapes are cut as by a search from
/// every opener to the end: a run not looked for again changes no cell.
@Test func skippedSearchesChangeNoCell() {
    var seed: UInt64 = 1422
    let alphabet: [Character] = ["`", "`", "`", "|", "\\", "a", " "]
    for _ in 0 ..< 5000 {
        let line = String((0 ..< 24).map { _ in
            seed = seed &* 6_364_136_223_846_793_005 &+ 1_442_695_040_888_963_407
            return alphabet[Int(seed >> 33) % alphabet.count]
        })
        #expect(MarkdownParser.cells(line) == searched(line), "\(line)")
    }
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
    ], first: true, plan: TablePlan(widths: [11, 18]))
    #expect(MarkdownBlock.parse(source) == [table])
    var stream = GrowingMarkdown()
    #expect(stream.blocks(of: source).blocks == [table])
}
