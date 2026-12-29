import AssistantKit
import SwiftUI

struct FileLabel: View {
    let path: String
    var detail = false

    static func symbol(_ path: String, directory: Bool = false) -> (String, NSColor) {
        if directory {
            return ("folder.fill", .systemBlue)
        }
        switch (path as NSString).pathExtension.lowercased() {
        case "swift": return ("swift", .systemOrange)
        case "png", "jpeg", "jpg", "gif", "webp": return ("photo", .systemTeal)
        case "rs", "py", "c", "h", "m", "ts", "js", "go", "cpp", "kt": return (
                "chevron.left.forwardslash.chevron.right",
                .systemIndigo,
            )
        case "md": return ("book", .systemTeal)
        case "json", "plist", "toml", "yaml", "yml": return ("tablecells", .systemTeal)
        default: return ("doc.text", .secondaryLabelColor)
        }
    }

    var body: some View {
        let file = path as NSString
        let icon = Self.symbol(path)
        HStack(spacing: 6) {
            Image(systemName: icon.0)
                .foregroundStyle(Color(nsColor: icon.1))
                .frame(width: 16)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: file.lastPathComponent).lineLimit(1).truncationMode(.middle)
                if detail, !file.deletingLastPathComponent.isEmpty {
                    Text(verbatim: file.deletingLastPathComponent).lineLimit(1).truncationMode(.middle)
                        .foregroundStyle(.secondary).font(.caption)
                }
            }
        }
        .font(.system(size: 13))
        .help(path)
    }
}

struct ReloadWorkspace: View {
    let problem: String
    let retry: () -> Void

    var body: some View {
        VStack(spacing: 9) {
            Text(problem).multilineTextAlignment(.center).textSelection(.enabled)
            Button("Try Again", action: retry)
        }.font(.callout).padding(10)
    }
}

struct WorkspaceNavigator: View {
    @Bindable var browser: WorkspaceBrowser

    var body: some View {
        VStack(spacing: 0) {
            Picker("Workspace", selection: Binding(
                get: { browser.pane },
                set: { browser.switchTo($0) },
            )) {
                Label("Files", systemImage: "folder").tag(WorkspaceBrowser.Pane.files)
                Label("Changes", systemImage: "arrow.triangle.branch").tag(WorkspaceBrowser.Pane.changes)
            }
            .pickerStyle(.segmented).labelsHidden().padding(.horizontal, 9).padding(.vertical, 8)
            if browser.pane == .changes {
                ChangeList(browser: browser)
            } else if browser.filter.isEmpty {
                FileOutline(
                    browser: browser, revision: browser.revision, reveal: browser.revealRevision,
                    selected: browser.document?.id.path,
                )
            } else {
                WorkspaceLookup(browser: browser, palette: false, query: $browser.filter)
            }
            HStack(spacing: 5) {
                Image(systemName: "line.3.horizontal.decrease.circle")
                    .foregroundStyle(.secondary)
                TextField("Filter", text: $browser.filter)
                    .textFieldStyle(.plain)
                    .onExitCommand {
                        if browser.filter.isEmpty {
                            browser.popover = false
                        } else {
                            browser.filter = ""
                        }
                    }
                if !browser.filter.isEmpty {
                    Button("Clear", systemImage: "xmark.circle.fill") { browser.filter = "" }
                        .buttonStyle(.plain).labelStyle(.iconOnly)
                }
            }
            .padding(.vertical, 5).padding(.horizontal, 8)
            .background(.quaternary, in: .capsule)
            .padding(9)
        }
        .frame(maxHeight: .infinity)
    }
}

private struct ChangeList: View {
    let browser: WorkspaceBrowser
    @State private var filtered: WorkspaceChanges?

    private struct Query: Equatable {
        let summary: UUID?
        let text: String
    }

    var body: some View {
        let summary = browser.changes
        let query = Query(summary: summary?.id, text: browser.filter)
        Group {
            if let problem = browser.problem {
                ReloadWorkspace(problem: problem, retry: browser.refresh)
            } else if let summary, let shown = query.text.isEmpty ? summary : filtered {
                if !shown.edits.isEmpty {
                    counts(shown)
                    List(selection: selection) {
                        ForEach(shown.folders, id: \.self) { folder in
                            Section {
                                ForEach(shown.groups[folder] ?? []) { edit in
                                    entry(edit).tag(edit.path)
                                }
                            } header: {
                                let root = (browser.files.key.root as NSString).lastPathComponent
                                Text(verbatim: folder.isEmpty ? root : folder)
                                    .lineLimit(1).truncationMode(.middle)
                            }
                        }
                    }
                    .listStyle(.sidebar).scrollContentBackground(.hidden)
                    .environment(\.defaultMinListRowHeight, 22)
                } else {
                    Text(query.text.isEmpty ? "No recorded edits" : "No matching files")
                        .foregroundStyle(.secondary).padding()
                    Spacer()
                }
                if summary.outside > 0 {
                    Text("Outside this workspace: \(summary.outside)")
                        .font(.caption).foregroundStyle(.secondary).padding(.horizontal, 12)
                }
            } else {
                ProgressView().controlSize(.small)
            }
        }
        .frame(maxWidth: .infinity)
        .task(id: query) {
            guard let summary, !query.text.isEmpty else {
                filtered = nil
                return
            }
            let result = try? await summary.filtered(by: query.text)
            if !Task.isCancelled {
                filtered = result
            }
        }
    }

    private var selection: Binding<String?> {
        Binding(get: { browser.document?.id.path }, set: {
            if let path = $0 {
                browser.choose(FileReference(path), in: .changes)
            }
        })
    }

    private func entry(_ edit: WorkspaceEdit) -> some View {
        HStack(spacing: 4) {
            FileLabel(path: edit.path)
            Spacer(minLength: 0)
            Text(verbatim: edit.change.created ? "A" : "M")
                .foregroundStyle(edit.change.created ? Color.green : .blue)
                .font(.caption.bold())
                .accessibilityLabel(edit.change.created ? "Added" : "Modified")
        }
        .listRowInsets(.init(top: 2, leading: 6, bottom: 2, trailing: 6))
    }

    private func counts(_ summary: WorkspaceChanges) -> some View {
        let edits = summary.edits
        return HStack(spacing: 6) {
            Text(edits.count == 1 ? "1 file" : "\(edits.count) files")
            Spacer()
            if let totals = summary.totals {
                Text("+\(totals.added)").foregroundStyle(.green)
                Text("−\(totals.removed)").foregroundStyle(.red)
            }
        }
        .font(.caption.monospacedDigit()).foregroundStyle(.secondary)
        .padding(.horizontal, 14).padding(.vertical, 6)
    }
}
