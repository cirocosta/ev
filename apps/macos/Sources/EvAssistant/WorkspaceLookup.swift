import AssistantKit
import SwiftUI

struct FileMatches: Sendable {
    let files: [FileReference]
    let more: Bool

    /// Rank an exact path before basenames, even beyond the row cap.
    /// Preserve the server's order within each group.
    @concurrent static func find(_ query: String, in index: WorkspacePaths, root: String) async throws -> Self {
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        let address = FileReference.parse(query, root: root)
        let search = (address?.path ?? query).lowercased()
        let limit = 100
        var exact = [FileReference]()
        var names = [FileReference]()
        var paths = [FileReference]()
        var total = 0
        for (i, file) in index.files.enumerated() {
            if i.isMultiple(of: 256) {
                try Task.checkCancellation()
            }
            let value = file.lowercased()
            guard search.isEmpty || value.contains(search), FileReference.valid(file) else { continue }
            let match = FileReference(file, lines: address?.lines)
            let name = value.split(separator: "/").last ?? ""
            total += 1
            if let address, file.utf8.elementsEqual(address.path.utf8) {
                exact.insert(match, at: 0)
            } else if value == search || name == search {
                if exact.count < limit {
                    exact.append(match)
                }
            } else if !search.isEmpty, name.hasPrefix(search) {
                if names.count < limit {
                    names.append(match)
                }
            } else if paths.count < limit {
                paths.append(match)
            }
            if search.isEmpty, total > limit {
                break
            }
        }
        return Self(files: Array((exact + names + paths).prefix(limit)), more: total > limit)
    }
}

struct WorkspaceLookup: View {
    let browser: WorkspaceBrowser
    let palette: Bool
    @Binding var query: String
    @State private var paths: WorkspacePaths?
    @State private var error: String?
    @State private var matches: FileMatches?
    @State private var selected: String?
    @State private var resolved: String?
    @State private var submitted: String?
    @FocusState private var focused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if palette {
                HStack(spacing: 9) {
                    Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                    TextField("Open quickly by name or path:line", text: $query)
                        .textFieldStyle(.plain).font(.title3)
                        .focused($focused).onSubmit {
                            if resolved == query {
                                open(selected)
                            } else {
                                submitted = query
                            }
                        }
                        .onChange(of: query) {
                            if submitted != query {
                                submitted = nil
                            }
                        }
                        .onKeyPress(.upArrow) { move(-1) }
                        .onKeyPress(.downArrow) { move(1) }
                    Button("Close", systemImage: "xmark.circle.fill") { browser.searching = false }
                        .keyboardShortcut(.cancelAction).labelStyle(.iconOnly)
                        .buttonStyle(.plain).foregroundStyle(.secondary)
                }
                .padding(15)
                Divider()
            }
            results
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            if paths?.truncated == true || matches?.more == true {
                Text(paths?
                    .truncated == true ? "Only part of this workspace was indexed." : "Type more to narrow the list.")
                    .foregroundStyle(.secondary).font(.caption).padding(9)
            }
        }
        .onAppear { focused = palette }
        .task(id: browser.revision) {
            paths = nil
            matches = nil
            resolved = nil
            error = nil
            do {
                let entries = try await browser.files.paths()
                try Task.checkCancellation()
                paths = entries
                error = nil
            } catch {
                if !Task.isCancelled {
                    self.error = error.localizedDescription
                }
            }
        }
    }

    @ViewBuilder private var results: some View {
        if let error {
            ReloadWorkspace(problem: error, retry: browser.refresh)
        } else if let paths {
            ScrollViewReader { proxy in
                List(selection: $selected) {
                    ForEach(matches?.files ?? [], id: \.path) { match in
                        Button {
                            open(match.path)
                        } label: {
                            FileLabel(path: match.path, detail: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .tag(match.path)
                    }
                }
                .listStyle(.sidebar)
                .scrollContentBackground(.hidden)
                .onChange(of: selected) { _, path in
                    if let path {
                        proxy.scrollTo(path)
                    }
                }
                .overlay {
                    if matches?.files.isEmpty == true {
                        Text("No matching files").foregroundStyle(.secondary)
                    }
                }
                .task(id: query) {
                    do {
                        let result = try await FileMatches.find(query, in: paths, root: browser.files.key.root)
                        try Task.checkCancellation()
                        matches = result
                        selected = result.files.first?.path
                        resolved = query
                        if submitted == query {
                            submitted = nil
                            open(selected)
                        }
                    } catch {}
                }
            }
        } else {
            ProgressView("Finding files…").controlSize(.small)
        }
    }

    private func move(_ step: Int) -> KeyPress.Result {
        guard let rows = matches?.files, !rows.isEmpty else { return .ignored }
        let now = rows.firstIndex { $0.path == selected } ?? 0
        selected = rows[min(rows.count - 1, max(0, now + step))].path
        return .handled
    }

    private func open(_ path: String?) {
        guard let path, resolved == query, let match = matches?.files.first(where: { $0.path == path }) else { return }
        if palette {
            browser.filter = ""
        }
        browser.choose(match, in: .files)
    }
}

struct OpenQuickly: View {
    let browser: WorkspaceBrowser
    @State private var query = ""

    var body: some View {
        WorkspaceLookup(browser: browser, palette: true, query: $query)
            .frame(width: 458, height: 380)
    }
}
