import AssistantKit
import SwiftUI

@MainActor @Observable
final class WorkspaceBrowser {
    enum Mode { case chat, peek, browser, detached }
    enum Pane { case files, changes }

    let book: Notebook
    let page: Page
    let files: WorkspaceFiles
    var mode = Mode.chat
    var pane = Pane.files
    var navigator = true
    var compact = false
    var popover = false
    var searching = false
    var filter = ""
    var wrap = true
    var revision = 0
    private(set) var document: WorkspaceDocument?
    private(set) var changes: WorkspaceChanges?
    private(set) var problem: String?
    private(set) var askRevision = 0
    private(set) var revealRevision = 0
    @ObservationIgnored var expanded: Set<String> = [""]
    @ObservationIgnored private var positions: [WorkspaceDocument.Location: ReadingPlace] = [:]
    // Keep parsed text only within this chapter. Even a cache hit needs
    // a matching file version from the daemon before it can be displayed.
    @ObservationIgnored private let recent = NSCache<NSData, SourceLines>()
    @ObservationIgnored private var lastFile: String?
    @ObservationIgnored private var lastChange: String?

    init(_ book: Notebook, page: Page, key: WorkspaceKey) {
        self.book = book
        self.page = page
        files = WorkspaceFiles(daemon: book.daemon, key: key)
        recent.totalCostLimit = 12 << 20
        recent.countLimit = 6
    }

    var current: Bool {
        book.page === page && !book.suspended && book.item?.archived == false &&
            book.catalog?.host.owner == files.key.target.domain &&
            page.view.map(WorkspaceKey.init) == files.key
    }

    var canAsk: Bool {
        current && book.writable && page.view?.closed == false && !page.draft.busy && page.draft.pending == nil
    }

    func ask() {
        guard canAsk, let document, page.draft.add(document.reference) else { return }
        if mode != .detached {
            showChat()
        }
        askRevision += 1
    }

    func showChat() {
        searching = false
        popover = false
        mode = .chat
    }

    func peek(_ reference: FileReference) {
        guard current, FileReference.valid(reference.path) else { return }
        pane = .files
        filter = ""
        open(reference, diff: false)
        if mode != .detached {
            mode = .peek
        }
    }

    func browse() {
        if mode != .detached {
            mode = .browser
        }
        if document == nil || mode == .browser {
            navigator = true
        }
        if let path = document?.id.path, pane == .files {
            reveal(path)
        }
        if compact, document == nil {
            popover = true
        }
    }

    func switchTo(_ next: Pane) {
        if mode != .detached {
            mode = .browser
        }
        filter = ""
        navigator = true
        if pane != next {
            pane = next
            let path = document?.id.path
            if next == .changes {
                if let path, let edit = changes?.file(path) {
                    open(FileReference(edit.path), diff: true)
                } else if let path = lastChange ?? changes?.edits.first?.path {
                    open(FileReference(path), diff: true)
                } else {
                    document = nil
                }
            } else if let path = path ?? lastFile {
                open(FileReference(path), diff: false)
            }
        }
        if next == .files, let path = document?.id.path {
            reveal(path)
        }
        if compact {
            popover = true
        }
    }

    func toggleNavigator() {
        if compact {
            popover.toggle()
        } else {
            navigator.toggle()
        }
    }

    func choose(_ ref: FileReference, in pane: Pane) {
        self.pane = pane
        open(ref, diff: pane == .changes)
        popover = false
        searching = false
    }

    func open(_ reference: FileReference, diff: Bool) {
        let path = reference.path
        guard FileReference.valid(path) else { return }
        if pane == .files {
            lastFile = path
            reveal(path)
        } else {
            lastChange = path
        }
        let id = WorkspaceDocument.Location(path: path, diff: diff)
        if document?.id == id, reference.lines == nil {
            return
        }
        // A new citation can refer to lines added since the last preview.
        // Resolve it only after the current version has arrived.
        let place = reference.lines == nil ? positions[id] ?? ReadingPlace() : ReadingPlace()
        if let lines = reference.lines {
            place.reveal(lines)
        } else if !diff, let document, document.id.diff, document.id.path == path,
                  let selection = document.place.selection, selection != place.selection || place.top == nil
        {
            // A diff selection names the new lines in the working file.
            place.reveal(selection)
        }
        if positions.count >= 40, positions[id] == nil, let oldest = positions.keys.first {
            positions.removeValue(forKey: oldest)
        }
        positions[id] = place
        document = WorkspaceDocument(id: id, place: place, cache: recent)
    }

    private func reveal(_ path: String) {
        expanded.insert("")
        var part = ""
        for component in path.split(separator: "/").dropLast() {
            part += part.isEmpty ? String(component) : "/" + component
            expanded.insert(part)
        }
        revealRevision += 1
    }

    func refresh() {
        revision += 1
        problem = nil
    }

    func review() async {
        do {
            let summary = try await WorkspaceChanges.read(files)
            guard !Task.isCancelled, current else { return }
            changes = summary
            problem = nil
            guard pane == .changes else { return }
            let path = document?.id.path ?? lastFile
            if let found = path.flatMap(summary.file) ?? summary.edits.first {
                if document?.id.path != found.path {
                    open(FileReference(found.path), diff: true)
                }
            } else {
                document = nil
            }
        } catch {
            if !Task.isCancelled {
                problem = error.localizedDescription
            }
        }
    }
}

struct WorkspaceChanges: Sendable {
    let id = UUID()
    let totals: (added: Int, removed: Int)?
    let edits: [WorkspaceEdit]
    let groups: [String: [WorkspaceEdit]]
    let folders: [String]
    let outside: Int

    @concurrent static func read(_ files: WorkspaceFiles) async throws -> Self {
        let response = try await files.changes()
        let edits = response.files.compactMap { WorkspaceEdit(change: $0, root: files.key.root) }
        let outside = (response.outside ?? 0) + response.files.count - edits.count
        try Task.checkCancellation()
        return Self(edits, outside: outside)
    }

    @concurrent func filtered(by text: String) async throws -> Self {
        guard !text.isEmpty else { return self }
        var matches: [WorkspaceEdit] = []
        for (i, edit) in edits.enumerated() {
            if i.isMultiple(of: 128) {
                try Task.checkCancellation()
            }
            if edit.path.localizedStandardContains(text) {
                matches.append(edit)
            }
        }
        return Self(matches, outside: outside)
    }

    private init(_ edits: [WorkspaceEdit], outside: Int) {
        self.edits = edits
        self.outside = outside
        groups = Dictionary(grouping: edits, by: \.folder)
        folders = groups.keys.sorted()
        var added = 0
        var removed = 0
        for edit in edits {
            guard let plus = edit.change.added, let minus = edit.change.removed else {
                totals = nil
                return
            }
            added += plus
            removed += minus
        }
        totals = (added, removed)
    }

    func file(_ path: String) -> WorkspaceEdit? {
        groups[(path as NSString).deletingLastPathComponent]?.first { $0.path == path }
    }
}

struct WorkspaceEdit: Identifiable, Sendable {
    let path: String
    let change: RecordedChange
    var id: String {
        path
    }

    var folder: String {
        (path as NSString).deletingLastPathComponent
    }

    init?(change: RecordedChange, root: String) {
        guard let path = FileReference.relative(change.path, root: root) else { return nil }
        self.path = path
        self.change = change
    }
}

@MainActor @Observable
final class WorkspaceDocument {
    struct Location: Hashable {
        let path: String
        let diff: Bool
    }

    let id: Location
    let place: ReadingPlace
    private let cache: NSCache<NSData, SourceLines>
    private(set) var source: SourceLines?
    private(set) var image: CGImage?
    private(set) var error: String?
    private(set) var unavailableLines = false

    init(id: Location, place: ReadingPlace, cache: NSCache<NSData, SourceLines>) {
        self.id = id
        self.place = place
        self.cache = cache
    }

    var reference: FileReference {
        FileReference(id.path, lines: place.selection)
    }

    var canPoll: Bool {
        !id.diff && image == nil && source != nil
    }

    var loaded: Bool {
        source != nil || image != nil
    }

    private func checkSelection() {
        guard loaded, let range = place.selection else { return }
        guard let source, let first = source.row(range.lowerBound), let last = source.row(range.upperBound),
              first <= last, source.selection(IndexSet(integersIn: first ... last)) == range
        else {
            unavailableLines = true
            place.selection = nil
            return
        }
        unavailableLines = false
    }

    func read(from files: WorkspaceFiles) async {
        do {
            let next: SourceLines
            let path = id.path
            if id.diff {
                next = try await .patch(files.change(path))
            } else if ["png", "jpg", "jpeg", "gif", "webp"].contains((path as NSString).pathExtension.lowercased()) {
                let preview = try await files.image(path)
                try Task.checkCancellation()
                image = preview
                checkSelection()
                error = nil
                return
            } else {
                let key = Data(path.utf8) as NSData
                let last = source ?? cache.object(forKey: key)
                if let file = try await files.source(path, known: last?.version) {
                    next = try await .file(path, content: file.content, version: file.version)
                    try Task.checkCancellation()
                    cache.setObject(next, forKey: key, cost: next.memoryCost)
                } else if let last {
                    next = last
                } else {
                    throw DaemonError.invalid("The server did not return a file.")
                }
            }
            try Task.checkCancellation()
            error = nil
            if source !== next {
                source = next
                checkSelection()
            }
        } catch {
            if !Task.isCancelled {
                self.error = error.localizedDescription
            }
        }
    }
}
