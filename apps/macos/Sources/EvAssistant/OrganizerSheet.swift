import AssistantKit
import struct EvKit.SessionLabel
import SwiftUI
import UniformTypeIdentifiers

struct OrganizerSheet: View {
    let sheet: Organizer
    let book: Notebook
    let navigation: SidebarNavigation
    let catalog: Catalog

    var body: some View {
        switch sheet {
        case let .labels(item):
            LabelEditor(item: item, book: book, navigation: navigation)
        case .key:
            GroupForm(key: nil, moving: nil, book: book, navigation: navigation)
        case let .value(key, moving):
            GroupForm(key: key, moving: moving, book: book, navigation: navigation)
        case let .session(label):
            SessionForm(initial: label, owner: catalog.host.owner, book: book, navigation: navigation)
        case .quickSwitch:
            QuickSwitch(book: book, navigation: navigation)
        }
    }
}

private struct GroupForm: View {
    let key: String?
    let moving: ConversationItem?
    let book: Notebook
    let navigation: SidebarNavigation
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var saving = false
    @State private var failure: String?

    private var problem: String? {
        guard let key else { return SessionLabel.problem(key: text, value: "x") }
        if let error = SessionLabel.problem(key: key, value: text) {
            return error
        }
        if let moving {
            let group = ConversationGroup(key, value: text)
            if group.contains(moving) {
                return "Already in this group."
            }
            if group.replacement(for: moving) == nil {
                return "Remove a label first."
            }
        }
        return nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(key.map { "New \($0)" } ?? "Group by Label").font(.title2.bold()).lineLimit(2)
            if let moving {
                Text("Move \(moving.name)").lineLimit(2)
            }
            TextField(key == nil ? "Label key, such as team" : "Name", text: $text)
                .onChange(of: text) { failure = nil }
            if let failure {
                Text(failure).foregroundStyle(.red)
            } else if let problem, !text.isEmpty {
                Text(problem).foregroundStyle(.red)
            } else {
                Text(hint).font(.callout).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button(moving != nil ? "Move" : key == nil ? "Group" : "Add") {
                    Task { await apply() }
                }.keyboardShortcut(.defaultAction).disabled(problem != nil)
            }
        }.padding(20).frame(width: 360).disabled(saving).interactiveDismissDisabled(saving)
    }

    private var hint: String {
        if let key {
            return moving == nil
                ? "Drag a conversation here to give it a \(key) label. Empty groups stay in this window."
                : "Only the \(key) label will change. Files stay where they are."
        }
        return "Conversations without this key will appear together."
    }

    private func apply() async {
        guard !saving, problem == nil else { return }
        guard let key else {
            navigation.group(by: text)
            dismiss()
            return
        }
        let pair = SessionLabel(key: key, value: text)
        let group = ConversationGroup(pair)
        if let moving {
            guard let labels = group.replacement(for: moving) else { return }
            saving = true
            defer { saving = false }
            do {
                try await navigation.save(labels, on: moving, in: book, message: "Moved to \(group.name)")
            } catch {
                failure = error.localizedDescription
                return
            }
        } else {
            navigation.filter.emptyGroups.insert(pair)
        }
        navigation.show(group)
        dismiss()
    }
}

private struct SessionForm: View {
    let initial: SessionLabel?
    let owner: DaemonInfo.Owner
    let book: Notebook
    let navigation: SidebarNavigation
    @State private var directory: URL?
    @State private var choosing = false
    @State private var saving = false
    @State private var pending: NewSession?
    @State private var failure: String?
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("New Session").font(.title2.bold())
            if let initial {
                Label(initial.description, systemImage: "tag").lineLimit(2)
            }
            HStack {
                Image(systemName: "folder")
                Text(directory?.path ?? "Use a new folder on this Mac").truncationMode(.middle).lineLimit(1)
                Spacer(minLength: 0)
                if directory != nil {
                    Button("Remove", systemImage: "xmark.circle") { directory = nil }.labelStyle(.iconOnly)
                }
                Button("Choose Folder…") { choosing = true }
            }
            .disabled(pending != nil)
            Text("Tools run in this folder with your server account’s access.")
                .font(.callout).foregroundStyle(.secondary)
            if let failure {
                Text(failure).foregroundStyle(.red).fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                if saving {
                    ProgressView().controlSize(.small)
                }
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button(pending == nil ? "Create" : "Retry") { Task { await create() } }
                    .keyboardShortcut(.defaultAction)
            }
        }.padding(20).frame(width: 420)
            .disabled(saving).interactiveDismissDisabled(saving)
            .fileImporter(isPresented: $choosing, allowedContentTypes: [.folder]) { result in
                if case let .success(url) = result {
                    directory = url
                }
            }
    }

    private func create() async {
        guard !saving else { return }
        let request = pending ?? NewSession(directory: directory?.path, labels: initial.map { [$0] } ?? [])
        saving = true
        defer { saving = false }
        do {
            try await book.create(request, on: owner)
            navigation.composeOnPage = book.page?.id
            if let item = book.item {
                navigation.reveal(item)
            }
            dismiss()
        } catch {
            if case let DaemonError.refused(status, _, _, _) = error, (400 ..< 500).contains(status), pending == nil {
                failure = error.localizedDescription
            } else {
                pending = request
                failure = "\(error.localizedDescription) Retry checks the same session."
            }
        }
    }
}
