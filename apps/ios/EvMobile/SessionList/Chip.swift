import SwiftUI

/// One of the new session page's choices, as a small neutral capsule
/// with its symbol and a chevron: the label of its menu.
struct Chip: View {
    let title: String
    let symbol: String

    init(_ title: String, symbol: String) {
        self.title = title
        self.symbol = symbol
    }

    var body: some View {
        HStack(spacing: 5) {
            Image(systemName: symbol)
                .font(.caption.weight(.medium))
                .foregroundStyle(Theme.inkDim)
            Text(title)
                .lineLimit(1)
            Image(systemName: "chevron.down")
                .font(.caption2.weight(.semibold))
                .foregroundStyle(Theme.faint)
        }
        .font(.footnote)
        .foregroundStyle(.primary)
        .padding(.horizontal, 10)
        .padding(.vertical, 7)
        .background(Theme.fillStrong, in: .capsule)
        // the capsule stays small; the touch region is the 44pt a finger needs.
        .frame(minHeight: 44)
        .contentShape(.rect)
    }
}
