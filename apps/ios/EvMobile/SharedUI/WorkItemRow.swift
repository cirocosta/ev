import SwiftUI

struct WorkItemRow<Status: View>: View {
    let title: String
    let metadata: String
    var updatedAt: Date?
    @ViewBuilder let status: () -> Status
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        VStack(alignment: .leading, spacing: Space.tight) {
            Text(title)
                .font(.summaryTitle)
                .foregroundStyle(Theme.ink)
                .lineLimit(typeSize.isAccessibilitySize ? nil : 2)

            let vertical = AnyLayout(VStackLayout(alignment: .leading, spacing: Space.tight))
            let horizontal = AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: Space.close))
            if typeSize.isAccessibilitySize {
                details(vertical)
            } else if updatedAt != nil {
                ViewThatFits(in: .horizontal) {
                    details(horizontal, trailingDate: true)
                    details(vertical)
                }
            } else {
                details(horizontal)
            }
        }
    }

    private func details(_ layout: AnyLayout, trailingDate: Bool = false) -> some View {
        layout {
            Text(metadata)
                .font(.footnote)
                .foregroundStyle(Theme.inkDim)
                .fixedSize(horizontal: trailingDate, vertical: false)
            status()
                .fixedSize(horizontal: trailingDate, vertical: false)
            if let updatedAt {
                if trailingDate {
                    Spacer(minLength: 0)
                }
                let format = Date.RelativeFormatStyle(presentation: .numeric, unitsStyle: .abbreviated)
                Text(updatedAt, format: format)
                    .font(.footnote.monospacedDigit())
                    .foregroundStyle(Theme.inkDim)
                    .accessibilityLabel(Text("Updated \(updatedAt, format: format)"))
                    .fixedSize(horizontal: trailingDate, vertical: false)
            }
        }
    }
}

struct WorkItemStatus: View {
    let title: String
    let tint: Color

    var body: some View {
        Text(title)
            .font(.caption.weight(.semibold))
            .padding(.horizontal, Space.close)
            .padding(.vertical, 3)
            .foregroundStyle(Theme.ink)
            .background(tint.opacity(0.14), in: .capsule)
    }
}

extension View {
    func summaryRowInsets() -> some View {
        workItemInsets(top: Space.card, bottom: Space.card)
    }

    func workItemInsets(top: CGFloat = Space.item, bottom: CGFloat = Space.item) -> some View {
        listRowInsets(EdgeInsets(top: top, leading: Space.card, bottom: bottom, trailing: Space.card))
    }
}
