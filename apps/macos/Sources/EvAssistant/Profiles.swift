import AssistantKit
import SwiftUI
import UniformTypeIdentifiers

struct AssistantList: View {
    let book: Notebook
    @Binding var editor: ProfileEdit?
    @State private var filter = ""

    var body: some View {
        VStack(spacing: 0) {
            List(selection: Binding(get: { book.selection }, set: { book.select($0) })) {
                if !book.suspended {
                    if matches("ev Default") {
                        Label("Default", systemImage: "bubble.left")
                            .tag(AssistantID.primary)
                    }
                    Section("Assistants") {
                        ForEach(
                            (book.catalog?.named ?? []).filter { matches($0.config.name) },
                            id: \.config.id,
                        ) { entry in
                            Label {
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(entry.config.name).lineLimit(1)
                                    if duplicate(entry.config.name) {
                                        Text(String(entry.config.id.prefix(8))).font(.caption.monospaced()).opacity(0.7)
                                    }
                                }
                            } icon: {
                                Image(systemName: entry.current?
                                    .status == "running" ? "ellipsis.bubble.fill" : "bubble.left")
                            }
                            .tag(AssistantID.named(entry.config.id))
                            .help(entry.config.id)
                            .contextMenu {
                                Button("Rename…") { editor = .rename(entry.config) }
                                Button("Edit Instructions…") { editor = .instructions(entry.config) }
                            }
                        }
                    }
                }
            }
            .listStyle(.sidebar)
            .searchable(text: $filter, placement: .sidebar, prompt: "Find an assistant")
            .navigationTitle("ev Assistant")
            HStack {
                Button("New Assistant", systemImage: "plus") { editor = .create }
                    .disabled(book.catalog == nil || book.suspended)
                Spacer()
                Button("Refresh", systemImage: "arrow.clockwise") {
                    Task { await book.refresh() }
                }
                .labelStyle(.iconOnly)
                .disabled(book.loading || book.suspended)
            }.buttonStyle(.plain).padding(16)
        }
    }

    private func duplicate(_ name: String) -> Bool {
        name == "Default" || name == "ev" || (book.catalog?.named.lazy.filter { $0.config.name == name }.count ?? 0) > 1
    }

    private func matches(_ name: String) -> Bool {
        filter.isEmpty || name.localizedStandardContains(filter)
    }
}

struct AssistantDetails: View {
    let book: Notebook
    @Binding var editor: ProfileEdit?
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Mark(size: 33)
                VStack(alignment: .leading, spacing: 2) {
                    Text(book.title).font(.headline).lineLimit(2)
                    Text(book.profile == nil ? "Default on this Mac" : "On this Mac")
                        .foregroundStyle(.secondary)
                }
                Spacer()
                if let profile = book.profile {
                    Button("Rename", systemImage: "pencil") { editor = .rename(profile) }
                        .labelStyle(.iconOnly)
                }
            }
            if let profile = book.profile {
                Text(profile.id).font(.caption.monospaced()).textSelection(.enabled).foregroundStyle(.secondary)
                if let project = profile.project {
                    Label(project, systemImage: "folder").textSelection(.enabled).lineLimit(3)
                }
                Button("Edit Instructions…") { editor = .instructions(profile) }
            }
            if let page = book.page {
                Divider()
                LabeledContent("Chapter", value: "\(page.chapter.number)")
                if !page.chapter.model.isEmpty {
                    LabeledContent("Model", value: page.chapter.model)
                }
                if let view = page.view {
                    LabeledContent("Turns", value: "\(view.endedTurns)")
                    if !view.controller.isEmpty {
                        if view.controller == book.daemon.client {
                            Button("Release Control") {
                                dismiss()
                                Task {
                                    do {
                                        try await book.daemon.release(page.target)
                                    } catch {
                                        if page === book.page {
                                            book.notice = error.localizedDescription
                                        }
                                    }
                                }
                            }
                        } else {
                            Text("Another client has control.").foregroundStyle(.secondary)
                        }
                    }
                }
                if page.chapter.previous != nil {
                    Button("Show Earlier Messages") { dismiss(); Task { await book.previous() } }
                }
                if book.newer != nil {
                    Button("Show Latest Chapter") { dismiss(); book.showLatest() }
                }
            }
        }
        .padding(18).frame(width: 316)
    }
}

enum ProfileEdit: Identifiable, Equatable {
    case create
    case rename(Profile)
    case instructions(Profile)

    var title: String {
        switch self {
        case .create: "New Assistant"
        case .rename: "Rename Assistant"
        case .instructions: "Edit Instructions"
        }
    }

    var profile: Profile? {
        switch self {
        case .create: nil
        case let .rename(config), let .instructions(config): config
        }
    }

    var id: String {
        title + (profile?.id ?? "")
    }
}

struct ProfileForm: View {
    let change: ProfileEdit
    let owner: DaemonInfo.Owner
    let book: Notebook
    @State private var name = ""
    @State private var instructions = ""
    @State private var directory: URL?
    @State private var choosingFolder = false
    @State private var saving = false
    @State private var issue: String?
    @State private var needsReview = false
    @Environment(\.dismiss) private var dismiss

    private var trimmed: String {
        name.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var nameOK: Bool {
        !trimmed.isEmpty && trimmed.utf8.count <= 128 && trimmed.rangeOfCharacter(from: .controlCharacters) == nil
    }

    private var changed: Bool {
        switch change {
        case .create: true
        case let .rename(profile): trimmed != profile.name
        case let .instructions(profile): instructions != profile.instructions
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(change.title).font(.title2.bold())
            if let profile = change.profile {
                Text("\(profile.name) · \(profile.id.prefix(8))")
                    .foregroundStyle(.secondary).textSelection(.enabled)
            }
            if case .instructions = change {} else {
                TextField("Name", text: $name)
                if !name.isEmpty,
                   !nameOK
                {
                    Text("Use 1 to 128 bytes without control characters.").foregroundStyle(.red)
                }
            }
            if case .rename = change {} else {
                Text("Instructions").fontWeight(.medium)
                TextEditor(text: $instructions)
                    .font(.body).padding(5).scrollContentBackground(.hidden)
                    .background(.background, in: .rect(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).stroke(.quaternary))
                    .frame(height: 150)
                if instructions.utf8.count > 65536 {
                    Text("Keep instructions within 65,536 bytes.").foregroundStyle(.red)
                }
            }
            if change == .create {
                HStack {
                    Button("Choose Folder…") { choosingFolder = true }
                    Text(directory?.path ?? "Use the assistant’s own folder").lineLimit(1).truncationMode(.middle)
                    if directory != nil {
                        Button("Remove", systemImage: "xmark.circle") { directory = nil }.labelStyle(.iconOnly)
                    }
                }
                Text("This is the working directory. Tools run with your server account’s access.")
                    .font(.callout).foregroundStyle(.secondary)
            }
            if let issue {
                Text(issue).foregroundStyle(.red).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Spacer()
                Button(needsReview ? "Close" : "Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button(change == .create ? "Create" : "Save") { Task { await save() } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(!changed || !nameOK || instructions.utf8.count > 65536 || needsReview)
            }
        }
        .disabled(saving)
        .interactiveDismissDisabled(saving)
        .padding(24).frame(width: 445)
        .fileImporter(isPresented: $choosingFolder, allowedContentTypes: [.folder]) { result in
            if case let .success(folder) = result {
                directory = folder
            }
        }
        .onAppear {
            name = change.profile?.name ?? ""
            instructions = change.profile?.instructions ?? ""
        }
    }

    private func save() async {
        guard !saving, !needsReview, owner == book.catalog?.host.owner, !book.suspended else { return }
        saving = true
        defer { saving = false }
        do {
            let profile: Profile
            switch change {
            case .create:
                let new = NewAssistant(name: trimmed, project: directory?.path, instructions: instructions)
                profile = try await book.daemon.create(new, on: owner)
            case let .rename(old):
                profile = try await book.daemon.rename(old, to: trimmed, on: owner)
            case let .instructions(old):
                profile = try await book.daemon.save(old, instructions: instructions, on: owner)
            }
            await book.refresh()
            guard owner == book.catalog?.host.owner, !book.suspended else { return }
            if change == .create {
                book.select(.named(profile.id))
            }
            dismiss()
        } catch let DaemonError.refused(400, _, _, message) {
            issue = message
        } catch {
            needsReview = true
            issue = "\(error.localizedDescription) Copy your changes here, then check the assistant list."
            await book.refresh()
        }
    }
}
