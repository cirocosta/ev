import EvKit
import SwiftUI

struct ThreadResolutionControl: View {
    let discussion: PullDiscussion
    let root: Int
    let target: GitHub.ResolutionTarget?
    var placementIsCurrent: () -> Bool = { true }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let entry = discussion.record(root: root, node: target?.threadId) {
                Text(entry.acknowledged ? "Outcome unconfirmed" : "Waiting for confirmation")
                    .font(.caption)
                Button("Check Status") { Task { await discussion.check(entry) } }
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
            if let notice = discussion.notice[root] { Text(notice).font(.caption) }
        }
        .buttonStyle(.borderless)
    }
}
