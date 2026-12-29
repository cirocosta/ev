import AssistantKit
import SwiftUI
import UniformTypeIdentifiers

/// AppKit can still put a transparent outline in the key loop.
/// Detach the native sidebar on close and reuse it on reopen.
struct AssistantSidebar: NSViewRepresentable {
    let list: AssistantList
    let visible: Bool

    func makeCoordinator() -> NSHostingView<AssistantList> {
        let host = NSHostingView(rootView: list)
        host.sizingOptions = []
        host.autoresizingMask = [.width, .height]
        return host
    }

    func makeNSView(context _: Context) -> NSView {
        NSView()
    }

    func updateNSView(_ box: NSView, context: Context) {
        let host = context.coordinator
        guard visible else {
            host.removeFromSuperview()
            return
        }
        host.rootView = list
        if host.superview == nil {
            host.frame = box.bounds
            box.addSubview(host)
        }
    }
}

struct AssistantList: View {
    let book: Notebook
    @Binding var editor: ProfileEdit?
    @Binding var filter: String
    // The detached outline must not observe the notebook. The parent
    // supplies a fresh snapshot before attaching it again.
    let named: [CatalogEntry]?
    let selected: AssistantID
    let loading: Bool
    let suspended: Bool

    var body: some View {
        VStack(spacing: 0) {
            AssistantSearch(text: $filter)
                .padding(.horizontal, 13)
                .padding(.top, 9)
                .padding(.bottom, 6)
            List(selection: Binding(get: { selected }, set: { book.select($0) })) {
                if !suspended {
                    let showsDefault = matches("ev Default")
                    if showsDefault {
                        Label("Default", systemImage: "bubble.left")
                            .tag(AssistantID.primary)
                    }
                    Section("Assistants") {
                        let entries = named ?? []
                        let duplicates = Self.duplicateNames(entries)
                        ForEach(
                            entries.filter { matches($0.config.name) },
                            id: \.config.id,
                        ) { entry in
                            Label {
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(entry.config.name).lineLimit(1)
                                    if duplicates.contains(entry.config.name) {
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
                    // AppKit can reenter row measurement when the section
                    // moves and inserts children in the same update.
                    .id(showsDefault)
                }
            }
            .listStyle(.sidebar)
            .scrollContentBackground(.hidden)
            HStack {
                Button("New Assistant", systemImage: "plus") { editor = .create }
                    .disabled(named == nil || suspended)
                Spacer()
                Button("Refresh", systemImage: "arrow.clockwise") {
                    Task { await book.refresh() }
                }
                .labelStyle(.iconOnly)
                .help("Refresh Assistants (⇧⌘R)")
                .disabled(loading || suspended)
            }.buttonStyle(.plain).padding(16)
        }
    }

    /// Filtering the list must not hide a name collision.
    static func duplicateNames(_ entries: [CatalogEntry]) -> Set<String> {
        var seen = Set<String>()
        var duplicates: Set = ["Default", "ev"]
        for entry in entries {
            let name = entry.config.name
            if !seen.insert(name).inserted {
                duplicates.insert(name)
            }
        }
        return duplicates
    }

    private func matches(_ name: String) -> Bool {
        filter.isEmpty || name.localizedStandardContains(filter)
    }
}

private struct AssistantSearch: NSViewRepresentable {
    @Binding var text: String

    func makeNSView(context: Context) -> NSSearchField {
        let field = NSSearchField()
        field.placeholderString = "Find an assistant"
        field.setAccessibilityLabel("Find an assistant")
        field.sendsSearchStringImmediately = true
        field.target = context.coordinator
        field.action = #selector(Coordinator.search)
        return field
    }

    func updateNSView(_ field: NSSearchField, context _: Context) {
        if field.stringValue != text {
            field.stringValue = text
        }
    }

    func makeCoordinator() -> Coordinator {
        Coordinator($text)
    }

    @MainActor final class Coordinator: NSObject {
        private let text: Binding<String>

        init(_ text: Binding<String>) {
            self.text = text
        }

        @objc func search(_ field: NSSearchField) {
            text.wrappedValue = field.stringValue
        }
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
    @State private var pending: ProfileWrite?
    @State private var review: ProfileWrite.Review?
    @State private var reviewed: Profile?
    @Environment(\.dismiss) private var dismiss

    init(change: ProfileEdit, owner: DaemonInfo.Owner, book: Notebook) {
        self.change = change
        self.owner = owner
        self.book = book
        _name = State(initialValue: change.profile?.name ?? "")
        _instructions = State(initialValue: change.profile?.instructions ?? "")
    }

    private var base: Profile? {
        reviewed ?? change.profile
    }

    private var trimmed: String {
        name.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var nameOK: Bool {
        if case .instructions = change {
            return true
        }
        return Profile.validName(name)
    }

    private var changed: Bool {
        switch change {
        case .create: true
        case .rename: trimmed != base?.name
        case .instructions: instructions != base?.instructions
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(change.title).font(.title2.bold())
            if let profile = base {
                Text("\(profile.name) · \(profile.id.prefix(8))")
                    .foregroundStyle(.secondary).textSelection(.enabled)
            }
            if case .changed = review {
                Text("Your draft").font(.headline)
            }
            fields.disabled(pending != nil)
            if let pending {
                recovery(pending)
            }
            if let issue {
                Text(issue).foregroundStyle(.red).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            }
            actions
        }
        .disabled(saving)
        .interactiveDismissDisabled(saving)
        .padding(24).frame(width: 445)
        .fileImporter(isPresented: $choosingFolder, allowedContentTypes: [.folder]) { result in
            if case let .success(folder) = result {
                directory = folder
            }
        }
    }

    @ViewBuilder
    private var fields: some View {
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
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        }
    }

    @ViewBuilder
    private func recovery(_ write: ProfileWrite) -> some View {
        switch review {
        case let .changed(latest):
            Text("On the server").font(.headline)
            let value = serverValue(latest)
            ScrollView {
                Text(value.isEmpty ? "No instructions" : value)
                    .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
            }.frame(maxHeight: 115)
            Text("Choose a version to edit. Only Save changes the server copy.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        case let .present(latest):
            Text(change == .create
                ? "The server already lists \(latest.name) with this ID."
                : "The server has your changes.")
        case .retry:
            Text("The server has not confirmed the save. Retry uses the same request.")
        case nil:
            Text(saving ? "Checking assistant \(write.id.prefix(8))…" :
                "Could not check assistant \(write.id.prefix(8)).")
        }
    }

    private var actions: some View {
        HStack {
            if let pending, review == nil || review == .retry {
                Button("Check Again") { Task { await checkAgain(pending) } }
            }
            Spacer()
            if case let .present(latest) = review {
                Button("Done") { done(latest) }.keyboardShortcut(.defaultAction)
            } else {
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                if case let .changed(latest) = review {
                    Button("Use Server Version") { edit(latest, keepDraft: false) }
                    Button("Keep My Draft") { edit(latest, keepDraft: true) }
                } else if review == .retry {
                    Button("Retry") { Task { await save() } }
                } else if pending == nil {
                    Button(change == .create ? "Create" : "Save") { Task { await save() } }
                        .keyboardShortcut(.defaultAction)
                        .disabled(!changed || !nameOK || instructions.utf8.count > 65536)
                }
            }
        }
    }

    private func serverValue(_ profile: Profile) -> String {
        if case .rename = change {
            return profile.name
        }
        return profile.instructions
    }

    private func edit(_ latest: Profile, keepDraft: Bool) {
        if !keepDraft {
            name = latest.name
            instructions = latest.instructions
        }
        reviewed = latest
        pending = nil
        review = nil
        issue = nil
    }

    private func save() async {
        guard !saving, owner == book.catalog?.host.owner, !book.suspended else { return }
        let write: ProfileWrite
        if let pending {
            guard review == .retry else { return }
            write = pending
        } else {
            switch change {
            case .create:
                write = .create(NewAssistant(name: trimmed, project: directory?.path, instructions: instructions))
            case let .rename(old):
                write = .rename(reviewed ?? old, trimmed)
            case let .instructions(old):
                write = .instructions(reviewed ?? old, instructions)
            }
        }
        saving = true
        defer { saving = false }
        do {
            let result = try await write.submit(via: book.daemon, on: owner)
            await finish(result)
        } catch let DaemonError.refused(status, _, reason, message)
            where (400 ..< 500).contains(status) && reason != "assistant_revision_mismatch" && pending == nil
        {
            issue = message
        } catch {
            pending = write
            await check(write)
        }
    }

    private func checkAgain(_ write: ProfileWrite) async {
        guard !saving else { return }
        saving = true
        defer { saving = false }
        await check(write)
    }

    private func check(_ write: ProfileWrite) async {
        guard owner == book.catalog?.host.owner, !book.suspended else { return }
        issue = nil
        review = nil
        do {
            review = try await write.check(via: book.daemon, on: owner)
            if case .present = review {
                await book.refresh()
            }
        } catch {
            issue = error.localizedDescription
        }
    }

    private func finish(_ profile: Profile) async {
        await book.refresh()
        done(profile)
    }

    private func done(_ profile: Profile) {
        guard owner == book.catalog?.host.owner, !book.suspended else { return }
        if change == .create {
            book.select(.named(profile.id))
        }
        dismiss()
    }
}
