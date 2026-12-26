import EvKit
import SwiftUI

/// A message the server did not acknowledge: retry keeps its input id,
/// so a send that did land is not run twice.
struct UnsentRow: View {
    let item: SessionModel.Outgoing
    /// Editing replaces the draft, so it waits for an empty one: two
    /// drafts never merge.
    let canEdit: Bool
    let retry: () -> Void
    let edit: () -> Void
    let dismiss: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize
    @ScaledMetric(relativeTo: .footnote) private var actionSpacing = Space.close

    private var rejectedPlanComment: Bool {
        item.rejected && item.planRevision != nil
    }

    var body: some View {
        let layout = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: Space.tight))
            : AnyLayout(HStackLayout(spacing: 10))
        layout {
            message
            if !typeSize.isAccessibilitySize {
                Spacer(minLength: 8)
            }
            actions
        }
        .font(.footnote)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(accessibleSummary)
    }

    private var message: some View {
        HStack(alignment: typeSize.isAccessibilitySize ? .firstTextBaseline : .center, spacing: 10) {
            Image(systemName: item.rejected ? "exclamationmark.circle.fill" : "questionmark.circle.fill")
                .foregroundStyle(item.rejected ? AnyShapeStyle(Theme.failed) : AnyShapeStyle(Theme.inkDim))
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .fontWeight(.semibold)
                Text(rejectedPlanComment ? item.failure ?? summary : summary)
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(rejectedPlanComment ? 3 : typeSize.isAccessibilitySize ? 2 : 1)
                if item.failure == SessionModel.upgradeMessage || item.failure == SessionModel.missingInputIdentity {
                    Text(item.failure ?? "")
                        .foregroundStyle(Theme.inkDim)
                }
                // only what is known unsent is offered back to queue.
                if missed {
                    Text("Edit it to send After This Turn.")
                        .foregroundStyle(Theme.inkDim)
                }
            }
        }
    }

    private var actions: some View {
        HStack(spacing: actionSpacing) {
            // only what the server refused can become a new message; one
            // that may have arrived is retried as itself, or left to the
            // session's record to settle.
            if item.rejected, item.planRevision == nil {
                Button(action: edit) { Text("Edit").hitTarget() }
                    .buttonStyle(.borderless)
                    .disabled(!canEdit)
            }
            if rejectedPlanComment {
                Button(action: dismiss) { Text("Dismiss").hitTarget() }
                    .buttonStyle(.borderless)
                    .contextMenu {
                        Button("Copy Feedback", systemImage: "doc.on.doc") { UIPasteboard.general.string = item.text }
                    }
            } else if !item.discarded, item.expectedIncarnation != nil {
                Button(action: retry) { Text("Retry").hitTarget() }
                    .buttonStyle(.borderless)
                    .fontWeight(.semibold)
            }
        }
    }

    private var accessibleSummary: String {
        if missed {
            return "\(title): \(summary). Edit it to send After This Turn."
        }
        if item.failure == SessionModel.upgradeMessage {
            return "\(title): \(summary). \(SessionModel.upgradeMessage)"
        }
        if item.failure == SessionModel
            .missingInputIdentity
        {
            return "\(title): \(summary). \(SessionModel.missingInputIdentity)"
        }
        return "\(title): \(rejectedPlanComment ? item.failure ?? summary : summary)"
    }

    /// A steer refused because its turn ended, with no doubtful attempt
    /// before it.
    private var missed: Bool {
        item.rejected && item.failure == SessionModel.missedTurn
    }

    private var title: String {
        if item.discarded {
            return "Discarded before delivery"
        }
        if missed {
            return "Its turn ended"
        }
        return item.rejected ? "Not sent" : "Delivery unconfirmed"
    }

    /// The message's words, and its images when it has any: an image-only
    /// message is not an empty one.
    private var summary: String {
        let images = item.attachments.count
        let count = images == 0 ? "" : "\(images) image\(images == 1 ? "" : "s")"
        return [item.text, count].filter { !$0.isEmpty }.joined(separator: " · ")
    }
}
