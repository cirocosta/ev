import EvKit
import SwiftUI

/// Selecting sessions in the list to archive them together (#1484): a
/// Select button, then native selection with Select All and Done, and
/// at the bottom the count and Archive, asked once for exactly the picks
/// shown (see `BulkSelection`).
struct BulkSelect: ViewModifier {
    let model: SessionsModel
    /// The rows on screen now, after scope and search.
    let sections: SessionSections
    let bulk: BulkSelection
    @State private var confirming = false

    func body(content: Content) -> some View {
        content
            .environment(\.editMode, .constant(bulk.selecting ? .active : .inactive))
            .toolbar {
                if bulk.selecting {
                    let shown = sections.needs + sections.running + sections.rest
                    let count = bulk.shown(shown).count
                    let pickable = Set(shown.lazy.filter(\.pickable).compactMap(\.picked))
                    let allPicked = !pickable.isEmpty && pickable.isSubset(of: bulk.picked)
                    ToolbarItem(placement: .topBarLeading) {
                        Button(allPicked ? "Deselect All" : "Select All") {
                            toggleAll(pickable)
                        }
                        .disabled(pickable.isEmpty || bulk.working)
                    }
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Done") { bulk.done() }
                            .disabled(bulk.working)
                    }
                    ToolbarItem(placement: .bottomBar) {
                        Text(count == 0 ? "Select Sessions" : "\(count) Selected")
                            .font(.subheadline)
                            .accessibilityIdentifier("bulk-count")
                    }
                    ToolbarSpacer(.flexible, placement: .bottomBar)
                    ToolbarItem(placement: .bottomBar) {
                        Button("Archive") {
                            bulk.confirm(shown)
                            confirming = true
                        }
                        .disabled(count == 0 || bulk.working)
                        .accessibilityIdentifier("bulk-archive")
                        // on the button: the popover points at what it hangs on.
                        .confirmationDialog(
                            bulk.pending.count == 1 ? "Archive 1 session?" : "Archive \(bulk.pending.count) sessions?",
                            isPresented: $confirming, titleVisibility: .visible
                        ) {
                            Button("Archive \(bulk.pending.count)") {
                                Task { await bulk.archive { await model.archive(picked: $0) } }
                            }
                            Button("Cancel", role: .cancel) {}
                        } message: {
                            Text(Self.explanation)
                        }
                    }
                } else if !sections.isEmpty {
                    // only over rows to pick: an empty scope has none (#1544).
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Select") { bulk.begin() }
                            .accessibilityIdentifier("bulk-select")
                    }
                }
            }
    }

    private func toggleAll(_ pickable: Set<Picked>) {
        if pickable.isSubset(of: bulk.picked) {
            bulk.picked.subtract(pickable)
        } else {
            bulk.picked.formUnion(pickable)
        }
    }

    /// What archiving does, said before it is done.
    static let explanation = "Each one closes and leaves these lists; its conversation is kept. "
        + "A workspace ev made for a session is removed, unless it has changes, which keep that session open. "
        + "Folders you chose are not touched."
}
