import AssistantKit
import struct EvKit.SessionLabel
import SwiftUI

/// Keep the sheet bound to the revision it showed, even if the sidebar
/// refreshes. Reloading a stale form is an explicit choice.
struct LabelEditor: View {
    private struct Field: Identifiable {
        let id = UUID()
        var key = ""
        var value = ""

        init(_ pair: SessionLabel? = nil) {
            key = pair?.key ?? ""
            value = pair?.value ?? ""
        }

        var label: SessionLabel {
            SessionLabel(key: key, value: value)
        }
    }

    private enum Focus: Hashable {
        case key(UUID)
        case value(UUID)
    }

    let book: Notebook
    let navigation: SidebarNavigation
    @State private var item: ConversationItem
    @State private var fields: [Field]
    @State private var saving = false
    @State private var failure: String?
    @FocusState private var focus: Focus?
    @Environment(\.dismiss) private var dismiss

    init(item: ConversationItem, book: Notebook, navigation: SidebarNavigation) {
        self.book = book
        self.navigation = navigation
        _item = State(initialValue: item)
        _fields = State(initialValue: item.labels.isEmpty ? [Field()] : item.labels.map { Field($0) })
    }

    private var latest: ConversationItem? {
        book.catalog?[item.id]
    }

    private var changed: Bool {
        !saving && latest?.target != item.target
    }

    private var labels: [SessionLabel] {
        fields.filter { !$0.key.isEmpty || !$0.value.isEmpty }.map(\.label).sorted()
    }

    private var problem: String? {
        do {
            try validateLabels(labels)
            return nil
        } catch { return error.localizedDescription }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 13) {
            HStack(spacing: 10) {
                Image(systemName: item.id.isSession ? "apple.terminal" : "bubble.left").font(.title3)
                VStack(alignment: .leading, spacing: 2) {
                    Text(item.name).font(.headline).lineLimit(2)
                    Text((item.id.isSession ? "Session" : "Assistant") + " · " + item.detail)
                        .foregroundStyle(.secondary).font(.callout).lineLimit(1)
                }
            }
            Divider()
            HStack {
                Text("Labels").fontWeight(.semibold)
                Spacer()
                Button("Add Label", systemImage: "plus") {
                    let new = Field()
                    fields.append(new)
                    focus = .key(new.id)
                }
                .buttonStyle(.link)
                .disabled(fields.count >= SessionLabel.sessionLimit || changed)
            }
            entries.disabled(changed)
            if changed {
                HStack {
                    if let latest, latest.canEditLabels {
                        Text("This conversation changed.").foregroundStyle(.secondary)
                        Spacer()
                        Button("Reload Labels") {
                            item = latest
                            fields = latest.labels.map { Field($0) }
                            failure = nil
                        }
                    } else {
                        Text("Labels are no longer available.").foregroundStyle(.secondary)
                    }
                }
            } else if let issue = problem ?? failure {
                Text(issue).font(.callout).foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
            }
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Save") { Task { await save() } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(changed || problem != nil || labels == item.labels || book.editingLabels)
            }
        }
        .padding(20).frame(width: 405)
        .disabled(saving).interactiveDismissDisabled(saving)
        .onChange(of: labels) { failure = nil }
        .onAppear {
            guard let first = fields.first else { return }
            focus = first.key.isEmpty ? .key(first.id) : .value(first.id)
        }
    }

    @ViewBuilder private var entries: some View {
        if fields.isEmpty {
            Text("No labels").foregroundStyle(.secondary)
        } else {
            ScrollViewReader { reader in
                ScrollView {
                    VStack(spacing: 8) {
                        ForEach($fields) { $field in
                            pair($field).id(field.id)
                        }
                    }.padding(4)
                }
                .frame(height: CGFloat(min(6, fields.count)) * 38)
                .scrollBounceBehavior(.basedOnSize)
                .onChange(of: focus) {
                    switch focus {
                    case let .key(id), let .value(id): reader.scrollTo(id)
                    case nil: break
                    }
                }
            }
        }
    }

    private func pair(_ field: Binding<Field>) -> some View {
        let id = field.wrappedValue.id
        let key = field.wrappedValue.key
        let values = book.catalog?.values[key] ?? []
        return HStack(spacing: 7) {
            HStack(spacing: 0) {
                TextField("Key", text: field.key).focused($focus, equals: .key(id))
                Menu("Keys") {
                    ForEach(navigation.filter.keys(in: book.catalog), id: \.self) { option in
                        Button(option) {
                            field.key.wrappedValue = option
                            focus = .value(id)
                        }
                    }
                }.labelsHidden().fixedSize()
            }
            .frame(width: 113).inputWell()
            Text("=").foregroundStyle(.secondary)
            HStack(spacing: 0) {
                TextField("Value", text: field.value).focused($focus, equals: .value(id))
                if !values.isEmpty {
                    Menu("Values") {
                        ForEach(values.prefix(60), id: \.self) { option in
                            Button(option.value) { field.value.wrappedValue = option.value }
                        }
                    }.labelsHidden().fixedSize()
                }
            }.inputWell()
            Button("Remove \(key.isEmpty ? "Label" : key)", systemImage: "minus.circle") {
                fields.removeAll { $0.id == id }
            }.buttonStyle(.plain).labelStyle(.iconOnly).foregroundStyle(.secondary)
        }
    }

    private func save() async {
        guard !saving, !changed else { return }
        saving = true
        do {
            try await navigation.save(labels, on: item, in: book)
            dismiss()
        } catch {
            saving = false
            failure = error.localizedDescription
        }
    }
}

private extension View {
    func inputWell() -> some View {
        textFieldStyle(.plain).menuStyle(.borderlessButton)
            .padding(.horizontal, 8).frame(height: 30)
            .background(.quinary, in: .rect(cornerRadius: 8))
    }
}
