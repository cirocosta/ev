import EvKit
import SwiftUI

/// Gives the thread another title. The field starts at the title shown;
/// empty, it goes back to the automatic one. The save names the title
/// this page last saw, so a rename made elsewhere meanwhile is not
/// overwritten: the server refuses, the reason shows, and the words
/// typed stay for another try.
struct RenameSheet: View {
    let model: SessionModel
    /// The title when the sheet opened.
    private let initial: String
    @State private var text: String
    @State private var saving = false
    @State private var error: String?
    /// A save whose outcome is not known: the same text goes again as
    /// the same request, which the server answers with what it recorded.
    @State private var unconfirmed: Rename?
    @FocusState private var focused: Bool
    @Environment(\.dismiss) private var dismiss

    init(model: SessionModel) {
        self.model = model
        initial = model.title
        _text = State(initialValue: model.title)
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Title", text: $text)
                        .focused($focused)
                        .submitLabel(.done)
                        .onSubmit(save)
                        .accessibilityIdentifier("rename-title")
                } footer: {
                    note
                }
                .listRowBackground(Theme.raised)
            }
            .paper()
            .navigationTitle("Rename")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save", action: save)
                        .disabled(!canSave)
                }
            }
        }
        .presentationDetents([.medium])
        .interactiveDismissDisabled(saving)
        .onAppear { focused = true }
    }

    /// Under the field: why the last save did not go through, that the
    /// title is too long, or what an empty one does.
    @ViewBuilder
    private var note: some View {
        if let error {
            Text(error).foregroundStyle(Theme.failed)
        } else if Rename.tooLong(text) {
            Text("\(trimmed.count) of \(Rename.limit) characters").foregroundStyle(Theme.failed)
        } else if seen != .automatic {
            Text("Leave it empty to go back to the automatic title.")
        }
    }

    private var trimmed: String {
        text.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var seen: TitleSeen {
        model.info?.titleSeen ?? .unknown
    }

    /// Something to save: another title, within the limit; an empty one
    /// only where there is a title to reset. A save that could not be
    /// confirmed can go again as it is.
    private var canSave: Bool {
        guard !saving, !Rename.tooLong(text) else { return false }
        if unconfirmed?.title == trimmed {
            return true
        }
        return trimmed != initial && !(trimmed.isEmpty && seen == .automatic)
    }

    private func save() {
        guard canSave else { return }
        let request = Rename.next(after: unconfirmed, text: text, seen: seen)
        saving = true
        error = nil
        Task {
            let failure = await model.rename(request)
            saving = false
            guard let failure else {
                dismiss()
                return
            }
            let refused = failure as? EvError
            // only the server's refusal says nothing was saved.
            unconfirmed = refused?.isRefusal == true ? nil : request
            error = failure.localizedDescription
            if refused?.status == 409 {
                // someone else renamed it: read their title, so the next
                // save is checked against it, and say what it is.
                await model.refreshInfo()
                if model.title != initial {
                    error = "\(failure.localizedDescription). The title is now “\(model.title)”."
                }
            }
        }
    }
}
