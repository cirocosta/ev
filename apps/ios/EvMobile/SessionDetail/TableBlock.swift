import EvKit
import SwiftUI

/// One row of a grid: each cell as wide as the table's plan makes its
/// column, long words wrapping inside it. The widths come from the plan
/// and the row's width, never from the cells, so nothing is measured to
/// place a column and every row of every part places it alike.
private struct TableColumns: Layout {
    let plan: TablePlan
    let spacing = Double(Space.card)

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache _: inout ()) -> CGSize {
        // asked for its own width, it has none: a phone's, to say something.
        let asked = proposal.width ?? 320
        let width = asked.isFinite ? asked : 320
        let heights = zip(subviews, plan.columns(in: width, spacing: spacing)).map { cell, column in
            cell.sizeThatFits(ProposedViewSize(width: column, height: nil)).height
        }
        return CGSize(width: width, height: heights.max() ?? 0)
    }

    func placeSubviews(in bounds: CGRect, proposal _: ProposedViewSize, subviews: Subviews, cache _: inout ()) {
        var x = bounds.minX
        for (cell, column) in zip(subviews, plan.columns(in: bounds.width, spacing: spacing)) {
            cell.place(at: CGPoint(x: x, y: bounds.minY), proposal: ProposedViewSize(width: column, height: nil))
            x += column + spacing
        }
    }
}

/// A table of an answer, on a screen the width of a hand.
///
/// A table of a few short cells is a grid, as written. Most tables an
/// agent writes are not that: a review's findings, with a sentence or a
/// paragraph in each cell, would be columns four words wide. Such a table
/// is shown row by row, each row a record: its cells one under the other,
/// each under the name its column gives it.
struct TableBlock: View {
    let header: [String]
    let rows: [[String]]
    /// False for a later part of a long table: the grid's header is shown
    /// with the first part only.
    var first = true
    /// How the whole table is laid out, of which this may be a part:
    /// decided where the table was parsed, not here from the rows at hand.
    let plan: TablePlan
    var gitHub: GitHubMarkdown?
    @Environment(\.dynamicTypeSize) private var typeSize

    /// Whether a first cell is a row's number or mark, under a header
    /// such as "#": short, and said by its place.
    nonisolated static func isIndex(header: String, cell: String) -> Bool {
        header.count <= 2 && !cell.isEmpty && cell.count <= 4
    }

    var body: some View {
        // at the largest sizes of type a column of a grid is a word wide:
        // every part of every table is records then.
        if plan.isGrid, !typeSize.isAccessibilitySize {
            grid
        } else {
            records
        }
    }

    /// Rows of columns as wide in every part of the table as its plan has
    /// them. A grid sized by the cells it holds would place the columns of
    /// each part by that part's cells, under a header only the first shows.
    private var grid: some View {
        VStack(alignment: .leading, spacing: Space.close) {
            if first {
                TableColumns(plan: plan) {
                    ForEach(Array(header.enumerated()), id: \.offset) { _, cell in
                        Text(styled(cell)).font(.eyebrow).foregroundStyle(Theme.inkDim)
                    }
                }
                Divider()
            }
            ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                TableColumns(plan: plan) {
                    // a row written short of the header is blank from
                    // there: a grid has few columns, so this stays small.
                    ForEach(header.indices, id: \.self) { i in
                        Text(i < row.count ? styled(row[i]) : AttributedString())
                    }
                }
            }
        }
    }

    private func styled(_ text: String) -> AttributedString {
        gitHub == nil ? inlineMarkdown(text) : MarkdownText.styled(text, gitHub: gitHub)
    }

    private var records: some View {
        VStack(alignment: .leading, spacing: Space.block) {
            ForEach(Array(rows.enumerated()), id: \.offset) { n, row in
                if n > 0 || !first {
                    Divider()
                }
                VStack(alignment: .leading, spacing: Space.close) {
                    ForEach(Array(row.enumerated()), id: \.offset) { i, cell in
                        if i == 0, gitHub == nil || cell.allSatisfy(\.isNumber), Self.isIndex(
                            header: header.first ?? "",
                            cell: cell
                        ) {
                            // a row's number needs no name over it.
                            Text(cell).font(.eyebrow).foregroundStyle(Theme.inkDim).monospacedDigit()
                        } else if !cell.isEmpty {
                            VStack(alignment: .leading, spacing: Space.hair) {
                                if i < header.count, !header[i].isEmpty {
                                    Text(styled(header[i])).font(.eyebrow).foregroundStyle(Theme.inkDim)
                                }
                                Text(styled(cell))
                            }
                        }
                    }
                }
                // a row is read as one thing: its column, then its value.
                .accessibilityElement(children: gitHub == nil ? .combine : .contain)
            }
        }
    }
}
