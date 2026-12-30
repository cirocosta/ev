import EvKit
import SwiftUI

extension SessionInfo {
    var canEditLabels: Bool {
        assistant == nil && !archived && status != "closed" && !incarnation.isEmpty
    }
}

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
                            .disabled(saving || !form.canSave || model.info?.canEditLabels != true)
                            .accessibilityIdentifier("save-labels")
                    }
                }
        }
        .presentationDetents([.medium, .large])
        .interactiveDismissDisabled(saving)
    }

    private func save() {
        guard !saving, form.canSave, model.info?.canEditLabels == true else { return }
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
            .accessibilityValue(labels.isEmpty ? "None" : labels.map(\.description).joined(separator: ", "))
            .accessibilityIdentifier("labels-chip")
            .sheet(isPresented: $picking) { StartLabelSheet(known: known, labels: $labels) }
    }

    private var title: String {
        guard let first = labels.first else { return "Labels" }
        return labels.count == 1 ? first.description : "\(first.description) + \(labels.count - 1)"
    }
}

/// Chooses labels when there is no session yet to put them on.
private struct StartLabelSheet: View {
    let known: [SessionLabel]
    @Binding var labels: [SessionLabel]
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            LabelPicker(known: known, chosen: labels) { labels.toggleLabel($0) }
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { dismiss() }
                    }
                }
        }
        .presentationDetents([.medium, .large])
    }
}

extension SessionLabel {
    /// Split at the first equals sign, including when a value starts with a combining mark.
    init?(entry: String) {
        let scalars = entry.unicodeScalars
        guard let separator = scalars.firstIndex(of: "=") else { return nil }
        self.init(key: String(scalars[..<separator]), value: String(scalars[scalars.index(after: separator)...]))
    }
}

/// Search existing labels or enter an exact key=value pair.
struct LabelPicker: View {
    let known: [SessionLabel]
    let chosen: [SessionLabel]
    var error: ErrorText?
    let toggle: (SessionLabel) -> Void
    @State private var query = ""
    /// Made here: they stay listed when they are taken off again.
    @State private var made: [SessionLabel] = []

    var body: some View {
        let labels = Set(known + chosen + made).sorted()
        let shown = query.isEmpty ? labels : labels.filter { $0.description.localizedCaseInsensitiveContains(query) }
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
                TextField("Find or add key=value", text: $query)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.done)
                    .onSubmit { choose() }
                    .accessibilityIdentifier("label-pair")
            }
            .listRowBackground(Theme.raised)
            Section {
                if let label = SessionLabel(entry: query), !labels.contains(label) {
                    if let problem = SessionLabel.problem(key: label.key, value: label.value) {
                        Text(problem).font(.footnote).foregroundStyle(Theme.failed)
                    } else {
                        Button { choose() } label: {
                            Label("Set \(label.description)", systemImage: "plus")
                        }
                        .accessibilityIdentifier("create-label")
                        .disabled(!canSelect(label))
                    }
                }
                ForEach(shown, id: \.self) { label in
                    row(label, isChosen: chosen.contains(label)).disabled(!canSelect(label))
                }
                if shown.isEmpty, SessionLabel(entry: query) == nil {
                    Text("Enter a key and value, like project=ev.").foregroundStyle(Theme.inkDim)
                }
            } footer: {
                if isFull {
                    Text("A session may have at most \(SessionLabel.sessionLimit) labels.")
                } else {
                    Text("Choosing a new value replaces the current one for that key.")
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

    private func canSelect(_ label: SessionLabel) -> Bool {
        chosen.count < SessionLabel.sessionLimit || chosen.contains { $0.key == label.key }
    }

    private func row(_ label: SessionLabel, isChosen: Bool) -> some View {
        Button { toggle(label) } label: {
            HStack {
                Text(label.description).foregroundStyle(Theme.ink)
                Spacer(minLength: Space.close)
                if isChosen {
                    Image(systemName: "checkmark").foregroundStyle(.tint).accessibilityHidden(true)
                }
            }
        }
        .accessibilityAddTraits(isChosen ? .isSelected : [])
        .accessibilityIdentifier("label-\(label.description)")
    }

    private func choose() {
        guard let label = SessionLabel(entry: query), SessionLabel.problem(key: label.key, value: label.value) == nil,
              canSelect(label) else { return }
        if !chosen.contains(label) {
            if !known.contains(label), !made.contains(label) {
                made.append(label)
            }
            toggle(label)
        }
        query = ""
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
                summary: "The labels changed elsewhere. Review the latest values before saving.",
                detail: why.detail
            ))
        }
    }
}
