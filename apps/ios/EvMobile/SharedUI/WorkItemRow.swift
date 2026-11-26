import SwiftUI

struct WorkItemRow<Status: View>: View {
    let title: String
    let metadata: String
    @ViewBuilder let status: () -> Status
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        VStack(alignment: .leading, spacing: Space.tight) {
            Text(title)
                .font(.summaryTitle)
                .foregroundStyle(Theme.ink)
                .lineLimit(typeSize.isAccessibilitySize ? nil : 2)

            let layout = typeSize.isAccessibilitySize
                ? AnyLayout(VStackLayout(alignment: .leading, spacing: Space.tight))
                : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: Space.close))
            layout {
                Text(metadata)
                    .font(.footnote)
                    .foregroundStyle(Theme.inkDim)
                status()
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
