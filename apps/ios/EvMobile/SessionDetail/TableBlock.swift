import EvKit
import SwiftUI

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

    /// The cells that still make a grid, and the characters of each.
    nonisolated static let gridColumns = 3
    nonisolated static let gridCell = 24

    /// Whether the table reads as a grid on a phone.
    nonisolated static func isGrid(header: [String], rows: [[String]]) -> Bool {
        header.count <= gridColumns && (rows + [header]).allSatisfy { $0.allSatisfy { $0.count <= gridCell } }
    }

    /// Whether a first cell is a row's number or mark, under a header
    /// such as "#": short, and said by its place.
    nonisolated static func isIndex(header: String, cell: String) -> Bool {
        header.count <= 2 && !cell.isEmpty && cell.count <= 4
    }

    var body: some View {
        if Self.isGrid(header: header, rows: rows) {
            grid
        } else {
            records
        }
    }

    private var grid: some View {
        Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: Space.card, verticalSpacing: Space.close) {
            if first {
                GridRow {
                    ForEach(Array(header.enumerated()), id: \.offset) { _, cell in
                        Text(inlineMarkdown(cell)).font(.eyebrow).foregroundStyle(Theme.inkDim)
                    }
                }
                Divider()
            }
            ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                GridRow {
                    ForEach(Array(row.enumerated()), id: \.offset) { _, cell in
                        Text(inlineMarkdown(cell))
                    }
                }
            }
        }
    }

    private var records: some View {
        VStack(alignment: .leading, spacing: Space.block) {
            ForEach(Array(rows.enumerated()), id: \.offset) { n, row in
                if n > 0 || !first {
                    Divider()
                }
                VStack(alignment: .leading, spacing: Space.close) {
                    ForEach(Array(row.enumerated()), id: \.offset) { i, cell in
                        if i == 0, Self.isIndex(header: header.first ?? "", cell: cell) {
                            // a row's number needs no name over it.
                            Text(cell).font(.eyebrow).foregroundStyle(Theme.inkDim).monospacedDigit()
                        } else if !cell.isEmpty {
                            VStack(alignment: .leading, spacing: Space.hair) {
                                if i < header.count, !header[i].isEmpty {
                                    Text(inlineMarkdown(header[i])).font(.eyebrow).foregroundStyle(Theme.inkDim)
                                }
                                Text(inlineMarkdown(cell))
                            }
                        }
                    }
                }
                // a row is read as one thing: its column, then its value.
                .accessibilityElement(children: .combine)
            }
        }
    }
}
