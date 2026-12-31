/// The lines of pipes being read, split into cells as they come: a table
/// still being written is made into a block again with each token, and
/// splitting all its lines each time cost a long one the square of its
/// rows. Its plan is weighed a row at a time for the same reason.
///
/// The lines are a table when the second is the rule under a header
/// (`| --- | :-: |`), and the paragraph they are otherwise, which is also
/// what a table still being written is until its rule arrives.
struct TableLines {
    private var lines: [String] = []
    private var header: [String] = []
    /// Whether the second line is a rule.
    private var ruled = false
    /// The rows under the rule, none wider than the header: long ones are
    /// cut. a short one stays short, its missing cells blank to whoever
    /// draws it; padded, a wide table of short rows held rows times
    /// columns of nothing.
    private var rows: [[String]] = []
    /// The longest cell of each column so far; nil once it is records.
    private var widths: [Int]?

    var isEmpty: Bool {
        lines.isEmpty
    }

    /// Adds `line`, and says whether it was split into cells: the lines
    /// after a second that is not a rule are a paragraph's, and have none.
    mutating func append(_ line: String) -> Bool {
        defer { lines.append(line) }
        switch lines.count {
        case 0:
            header = MarkdownParser.cells(line)
            widths = header.count <= TablePlan.gridColumns ? Array(repeating: 0, count: header.count) : nil
            weigh(header)
        case 1:
            let rule = MarkdownParser.cells(line)
            ruled = !rule.isEmpty && rule.allSatisfy { cell in
                cell.contains("-") && cell.allSatisfy { "-: ".contains($0) }
            }
        default:
            guard ruled else { return false }
            let row = Array(MarkdownParser.cells(line).prefix(header.count))
            rows.append(row)
            weigh(row)
        }
        return true
    }

    /// The table, or the paragraph, the lines are so far.
    var block: MarkdownBlock {
        guard lines.count >= 2, ruled else { return .paragraph(lines.joined(separator: "\n")) }
        // planned as the rows came, once for a text: the feed's rows are
        // made again far more often than a table changes.
        let plan = widths.map { TablePlan(widths: $0) } ?? TablePlan.records
        return .table(header: header, rows: rows, first: true, plan: plan)
    }

    private mutating func weigh(_ row: [String]) {
        guard var widths else { return }
        var weighed = 0
        self.widths = TablePlan.fits(row, into: &widths, weighed: &weighed) ? widths : nil
    }
}
