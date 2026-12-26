import SwiftUI

/// The newest text of a draft could not be saved: it lives only in memory
/// until a save succeeds. Shown only for a draft with something to lose.
struct UnsavedDraft: View {
    let drafts: Drafts

    var body: some View {
        Section {
            VStack(alignment: .leading, spacing: Space.tight) {
                Label("Not saved on this device", systemImage: "exclamationmark.triangle")
                    .font(.body.weight(.semibold))
                    .foregroundStyle(Theme.waiting)
                Text("Your latest changes are only in memory. If the app quits, it reopens with the last saved draft.")
                    .font(.footnote)
                if let reason = drafts.saveError {
                    Text(reason.summary).font(.footnote).foregroundStyle(Theme.inkDim).errorDetail(reason)
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("draft-unsaved")
            Button("Save Again", systemImage: "arrow.clockwise") { drafts.saveAgain() }
                .accessibilityIdentifier("draft-save-again")
        }
    }
}

/// The write was posted, but this device could not remove the sent draft:
/// a relaunch before the removal is saved finds the write pending again
/// and looks it up under its id. Retrying clears it; it does not send.
struct PostedNotCleared: View {
    let drafts: Drafts
    let cleared: () -> Void

    var body: some View {
        Section {
            VStack(alignment: .leading, spacing: Space.tight) {
                Label("Posted", systemImage: "checkmark.circle")
                    .font(.body.weight(.semibold))
                    .foregroundStyle(Theme.running)
                Text("This device could not clear the sent draft. If the app quits first, it checks GitHub for "
                    + "this write again under its id; it does not post it twice.")
                    .font(.footnote)
                if let reason = drafts.saveError {
                    Text(reason.summary).font(.footnote).foregroundStyle(Theme.inkDim).errorDetail(reason)
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("draft-cleanup-pending")
            Button("Clear Again", systemImage: "arrow.clockwise") {
                if drafts.saveAgain() {
                    cleared()
                }
            }
            .accessibilityIdentifier("draft-clear-again")
        }
    }
}
