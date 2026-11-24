import EvKit
import SwiftUI

/// Gives the thread another title. The field starts at the title shown;
/// empty, it goes back to the automatic one. The save names the revision
/// of the title the sheet opened on, so a rename made elsewhere meanwhile
/// is not overwritten: the server refuses, the reason and the title now
/// show, and the words typed stay for another try against that title.
struct RenameSheet: View {
    let model: SessionModel
    @State private var form: RenameForm
    @State private var text: String
    @State private var saving = false
    @State private var error: String?
    @FocusState private var focused: Bool
    @Environment(\.dismiss) private var dismiss

    init(model: SessionModel) {
        self.model = model
        _form = State(initialValue: RenameForm(title: model.title, info: model.info))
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
            // the keyboard follows a drag down and goes, as in Messages.
            .scrollDismissesKeyboard(.interactively)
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
        } else if form.custom {
            Text("Leave it empty to go back to the automatic title.")
        }
    }

    private var trimmed: String {
        text.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var canSave: Bool {
        !saving && form.canSave(text)
    }

    private func save() {
        guard canSave else { return }
        let request = form.request(text)
        saving = true
        error = nil
        Task {
            let failure = await model.rename(request)
            saving = false
            guard let failure else {
                dismiss()
                return
            }
            form.failed(request, failure)
            error = failure.localizedDescription
            if (failure as? EvError)?.status == 409 {
                // someone else renamed it: say what it is now, and only
                // then check the next save against it.
                await model.refreshInfo()
                if model.title != form.title {
                    error = "\(failure.localizedDescription). The title is now “\(model.title)”."
                }
                form.rebase(title: model.title, info: model.info)
            }
        }
    }
}
