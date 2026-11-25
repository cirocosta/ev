import EvKit
import SwiftUI

/// Selecting sessions in the list to archive them together (#1484): a
/// Select button, then native selection with Select All and Done, and
/// at the bottom the count and Archive, asked once for all of them.
struct BulkSelect: ViewModifier {
    let model: SessionsModel
    /// The rows on screen now, after scope and search.
    let shown: [SessionInfo]
    @Binding var selecting: Bool
    @Binding var picked: Set<Picked>
    @State private var confirming = false
    @State private var working = false

    private var pickable: Set<Picked> {
        Set(shown.filter(\.pickable).compactMap(\.picked))
    }

    private var allPicked: Bool {
        !pickable.isEmpty && pickable.isSubset(of: picked)
    }

    func body(content: Content) -> some View {
        content
            .environment(\.editMode, .constant(selecting ? .active : .inactive))
            .toolbar {
                if selecting {
                    ToolbarItem(placement: .topBarLeading) {
                        Button(allPicked ? "Deselect All" : "Select All") {
                            picked = allPicked ? [] : pickable
                        }
                        .disabled(pickable.isEmpty)
                    }
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Done") {
                            selecting = false
                            picked = []
                        }
                    }
                    ToolbarItem(placement: .bottomBar) {
                        Text(picked.isEmpty ? "Select Sessions" : "\(picked.count) Selected")
                            .font(.subheadline)
                            .accessibilityIdentifier("bulk-count")
                    }
                    ToolbarSpacer(.flexible, placement: .bottomBar)
                    ToolbarItem(placement: .bottomBar) {
                        Button("Archive") { confirming = true }
                            .disabled(picked.isEmpty || working)
                            .accessibilityIdentifier("bulk-archive")
                    }
                } else if model.loaded, !model.sessions.isEmpty {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Select") { selecting = true }
                            .accessibilityIdentifier("bulk-select")
                    }
                }
            }
            .confirmationDialog(
                picked.count == 1 ? "Archive 1 session?" : "Archive \(picked.count) sessions?",
                isPresented: $confirming, titleVisibility: .visible
            ) {
                Button("Archive \(picked.count)") { Task { await archive() } }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text(Self.explanation)
            }
    }

    /// What archiving does, said before it is done.
    static let explanation = "Each one closes and leaves these lists; its conversation is kept. "
        + "A workspace ev made for a session is removed, unless it has changes, which keep that session open. "
        + "Folders you chose are not touched."

    private func archive() async {
        working = true
        defer { working = false }
        let outcome = await model.archive(picked: picked)
        if outcome.settled {
            selecting = false
            picked = []
        } else {
            // what did not go stays picked, while it is still listed.
            let listed = Set(model.sessions.compactMap(\.picked))
            picked = picked.intersection(listed)
        }
    }
}
