import EvKit
import SwiftUI

struct ThreadResolutionControl: View {
    let discussion: PullDiscussion
    let root: Int
    let target: GitHub.ResolutionTarget?
    var placementIsCurrent: () -> Bool = { true }

    var body: some View {
        VStack(alignment: .leading, spacing: Space.tight) {
            if let entry = discussion.record(root: root) {
                Text(entry.acknowledged ? "Outcome unconfirmed" : "Waiting for confirmation")
                    .font(.caption)
                    .lineLimit(nil)
                    .fixedSize(horizontal: false, vertical: true)
                Button {
                    Task { await discussion.check(entry) }
                } label: {
                    Text("Check Status").hitTarget(.leading)
                }
                .disabled(!discussion.canCheck(entry))
                .accessibilityIdentifier("check-thread-resolution-\(root)")
            } else if placementIsCurrent(), let intent = discussion.intent(root: root, target: target) {
                Menu {
                    Button(intent.desired ? "Resolve" : "Reopen") {
                        Task { await discussion.send(intent, placementIsCurrent: placementIsCurrent) }
                    }
                } label: {
                    Label("Thread actions", systemImage: "ellipsis.circle").labelStyle(.iconOnly)
                }
                .accessibilityIdentifier("thread-resolution-\(root)")
            }
            if let notice = discussion.notice[root] {
                Text(notice)
                    .font(.caption)
                    .lineLimit(nil)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .buttonStyle(.borderless)
    }
}
