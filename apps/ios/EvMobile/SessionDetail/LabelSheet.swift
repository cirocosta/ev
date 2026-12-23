import EvKit
import SwiftUI

/// Changes a session's labels: the ones in use on its machine, or a new
/// one. Save replaces the set that was shown when the sheet opened, so a
/// change made elsewhere meanwhile is not overwritten: the sheet takes it
/// in, says so, and waits for another Save.
struct LabelSheet: View {
    let model: SessionModel
    let known: [SessionLabel]
    @State private var form: LabelForm
    @State private var saving = false
    @State private var error: ErrorText?
    @Environment(\.dismiss) private var dismiss

    init(model: SessionModel, known: [SessionLabel]) {
        self.model = model
        self.known = known
        _form = State(initialValue: LabelForm(info: model.info))
    }

    var body: some View {
        NavigationStack {
            LabelPicker(known: known + form.saved, chosen: form.chosen, error: error) { form.toggle($0) }
                .disabled(saving)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") { dismiss() }
                    }
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Save", action: save)
                            .disabled(saving || !form.canSave)
                            .accessibilityIdentifier("save-labels")
                    }
                }
        }
        .presentationDetents([.medium, .large])
        .interactiveDismissDisabled(saving)
    }

    private func save() {
        guard !saving, form.canSave else { return }
        saving = true
        error = nil
        Task {
            (form, error) = await model.save(form)
            saving = false
            if error == nil {
                dismiss()
            }
        }
    }
}

/// The new session page's labels: a quiet choice with the others, that
/// says the first label once there is one.
struct StartLabels: View {
    let known: [SessionLabel]
    @Binding var labels: [SessionLabel]
    @State private var picking = false

    var body: some View {
        Button { picking = true } label: { Chip(title, symbol: "tag") }
            .buttonStyle(.plain)
            .accessibilityLabel("Labels")
            .accessibilityValue(labels.isEmpty ? "None" : labels.map(\.name).joined(separator: ", "))
            .accessibilityIdentifier("labels-chip")
            .sheet(isPresented: $picking) { StartLabelSheet(known: known, labels: $labels) }
    }

    private var title: String {
        guard let first = labels.first else { return "Labels" }
        return labels.count == 1 ? first.name : "\(first.name) + \(labels.count - 1)"
    }
}

/// Chooses labels when there is no session yet to put them on.
private struct StartLabelSheet: View {
    let known: [SessionLabel]
    @Binding var labels: [SessionLabel]
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            LabelPicker(known: known, chosen: labels) { label in
                if labels.contains(where: { $0.id == label.id }) {
                    labels.removeAll { $0.id == label.id }
                } else {
                    labels = (labels + [label]).byName
                }
            }
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .presentationDetents([.medium, .large])
    }
}

/// The labels to pick from, with the chosen ones marked. The field finds
/// one, and makes the one it does not find.
struct LabelPicker: View {
    let known: [SessionLabel]
    let chosen: [SessionLabel]
    var error: ErrorText?
    let toggle: (SessionLabel) -> Void
    @State private var query = ""
    /// Made here: they stay listed when they are taken off again.
    @State private var made: [SessionLabel] = []

    var body: some View {
        let labels = (known + chosen + made).byName
        let shown = name.isEmpty ? labels : labels.filter { $0.name.localizedCaseInsensitiveContains(name) }
        let isFull = chosen.count >= SessionLabel.sessionLimit
        Form {
            if let error {
                Section {
                    Label(error.summary, systemImage: "exclamationmark.triangle")
                        .font(.footnote)
                        .foregroundStyle(Theme.failed)
                        .errorDetail(error)
                        .accessibilityIdentifier("labels-error")
                }
                .listRowBackground(Color.clear)
            }
            Section {
                // a field, not the bar's search, which takes the place of
                // Save while it is in use.
                TextField("Find or create a label", text: $query)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.done)
                    .onSubmit { choose(from: labels) }
                    .accessibilityIdentifier("label-name")
            }
            .listRowBackground(Theme.raised)
            Section {
                // names are told apart by case, as the ids made from them are.
                if !name.isEmpty, !labels.contains(where: { $0.name == name }) {
                    create.disabled(isFull)
                }
                ForEach(shown) { label in
                    let isChosen = chosen.contains { $0.id == label.id }
                    row(label, isChosen: isChosen).disabled(isFull && !isChosen)
                }
                if labels.isEmpty, name.isEmpty {
                    Text("No labels yet. Type a name to make one.").foregroundStyle(Theme.inkDim)
                }
            } footer: {
                if isFull {
                    Text("A session may have at most \(SessionLabel.sessionLimit) labels.")
                }
            }
            .listRowBackground(Theme.raised)
        }
        // the new session page centers its lines and tints its choices as
        // text, and a sheet takes that on.
        .multilineTextAlignment(.leading)
        .tint(.accentColor)
        // the keyboard follows a drag down and goes, as in Messages.
        .scrollDismissesKeyboard(.interactively)
        .paper()
        .navigationTitle("Labels")
        .navigationBarTitleDisplayMode(.inline)
    }

    private var name: String {
        query.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    @ViewBuilder private var create: some View {
        if let problem = SessionLabel.problem(with: name) {
            Text(problem).font(.footnote).foregroundStyle(Theme.failed)
        } else {
            Button { make() } label: {
                Label("Create “\(name)”", systemImage: "plus")
            }
            .accessibilityIdentifier("create-label")
        }
    }

    private func row(_ label: SessionLabel, isChosen: Bool) -> some View {
        Button { toggle(label) } label: {
            HStack {
                Text(label.name).foregroundStyle(Theme.ink)
                Spacer(minLength: Space.close)
                if isChosen {
                    Image(systemName: "checkmark").foregroundStyle(.tint).accessibilityHidden(true)
                }
            }
        }
        .accessibilityAddTraits(isChosen ? .isSelected : [])
        .accessibilityIdentifier("label-\(label.name)")
    }

    private func make() {
        let label = SessionLabel(named: name)
        made.append(label)
        toggle(label)
        query = ""
    }

    /// Return on a name: the label that has it, or a new one.
    private func choose(from labels: [SessionLabel]) {
        guard !name.isEmpty, chosen.count < SessionLabel.sessionLimit else { return }
        if let label = labels.first(where: { $0.name == name }) {
            if !chosen.contains(where: { $0.id == label.id }) {
                toggle(label)
            }
            query = ""
        } else if SessionLabel.problem(with: name) == nil {
            make()
        }
    }
}

extension SessionModel {
    /// Saves the form's labels. Without an error they are recorded;
    /// otherwise the form is the one to go on with.
    func save(_ form: LabelForm) async -> (form: LabelForm, error: ErrorText?) {
        var form = form
        let edit = form.request()
        do {
            _ = try await client.setLabels(id, edit)
            await refreshInfo()
            return (form, nil)
        } catch {
            let why = ErrorText(error) ?? "The labels were not saved."
            guard form.failed(edit, error) else {
                guard (error as? EvError)?.isRefusal != true else { return (form, why) }
                return (form, ErrorText(
                    summary: "The result is unknown. Save again to send the same change.", detail: why.detail
                ))
            }
            // someone else changed them: say so, and only then check the
            // next save against what is there now.
            guard let now = try? await client.session(id), form.moved(to: now) else { return (form, why) }
            await refreshInfo()
            return (form, ErrorText(
                summary: "The labels changed elsewhere. Your changes are still here: check them and save again.",
                detail: why.detail
            ))
        }
    }
}
