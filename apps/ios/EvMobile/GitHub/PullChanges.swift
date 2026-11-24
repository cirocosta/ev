import EvKit
import SwiftUI

/// A pull request's changes, file by file: each file's header stays at the
/// top while its lines scroll by, its hunks start with their header, and
/// each line carries its numbers on both sides, tinted as added or
/// removed. Review threads show under the line they are about. Patches
/// are parsed off the main actor, once per file.
struct PullChangesPage: View {
    let client: EvClient
    let repository: GitHub.Repository
    let number: Int
    @State private var files: [GitHub.PullFile] = []
    @State private var rows: [String: [Diff.Row]] = [:]
    @State private var threads: [GitHub.Thread] = []
    @State private var folded: Set<String> = []
    @State private var next: Int?
    @State private var loaded = false
    @State private var error: String?

    var body: some View {
        ScrollViewReader { reader in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
                    if loaded, !files.isEmpty {
                        summary
                    }
                    ForEach(files) { file in
                        Section {
                            if !folded.contains(file.id) {
                                DiffFileBody(file: file, rows: rows[file.id], threads: threads(for: file))
                            }
                        } header: {
                            DiffFileHeader(file: file, folded: folded.contains(file.id)) {
                                if folded.contains(file.id) {
                                    folded.remove(file.id)
                                } else {
                                    folded.insert(file.id)
                                }
                            }
                            .id(file.id)
                        }
                    }
                    if next != nil {
                        ProgressView()
                            .frame(maxWidth: .infinity)
                            .padding()
                            .onAppear { Task { await more() } }
                    }
                }
            }
            .background { Theme.background.ignoresSafeArea() }
            .overlay { placeholder }
            .navigationTitle("Changes")
            .navigationSubtitle("\(repository.fullName) #\(String(number))")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if files.count > 1 {
                    ToolbarItem(placement: .topBarTrailing) {
                        Menu {
                            ForEach(files) { file in
                                Button((file.filename as NSString).lastPathComponent) {
                                    withAnimation { reader.scrollTo(file.id, anchor: .top) }
                                }
                            }
                        } label: {
                            Label("Jump to File", systemImage: "list.bullet.indent")
                        }
                    }
                }
            }
        }
        .task {
            if !loaded {
                await load()
            }
        }
    }

    private var summary: some View {
        let added = files.reduce(0) { $0 + $1.additions }
        let removed = files.reduce(0) { $0 + $1.deletions }
        return HStack(spacing: Space.close) {
            Text("\(files.count) \(files.count == 1 ? "file" : "files")\(next == nil ? "" : "+")")
                .foregroundStyle(Theme.ink)
            Text("+\(added)").foregroundStyle(Theme.running)
            Text("−\(removed)").foregroundStyle(Theme.failed)
        }
        .font(.subheadline.weight(.semibold).monospacedDigit())
        .padding(.horizontal, Space.block + 4)
        .padding(.vertical, Space.block)
    }

    @ViewBuilder private var placeholder: some View {
        if let error, files.isEmpty {
            ContentUnavailableView {
                Label("Could Not Load Changes", systemImage: "exclamationmark.triangle")
            } description: {
                Text(error)
            } actions: {
                Button("Try Again") { Task { await load() } }
            }
        } else if !loaded {
            ProgressView()
        } else if files.isEmpty {
            ContentUnavailableView(
                "No Changes",
                systemImage: "doc",
                description: Text("This pull request changes no files.")
            )
        }
    }

    private func threads(for file: GitHub.PullFile) -> [GitHub.Thread] {
        threads.filter { $0.path == file.filename }
    }

    private func load() async {
        do {
            async let page = client.githubPullFiles(repository, pull: number)
            async let detail = client.githubDetail(repository, kind: .pull, number: number)
            let first = try await page
            files = first.files
            next = first.next
            threads = await (try? detail)?.threads ?? []
            error = nil
            await parse(first.files)
        } catch {
            self.error = error.localizedDescription
        }
        loaded = true
    }

    private func more() async {
        guard let page = next else { return }
        next = nil
        guard let more = try? await client.githubPullFiles(repository, pull: number, page: page) else {
            next = page
            return
        }
        let known = Set(files.map(\.id))
        let fresh = more.files.filter { !known.contains($0.id) }
        files += fresh
        next = more.next
        await parse(fresh)
    }

    /// Each file's patch as rows, parsed away from the main actor.
    private func parse(_ files: [GitHub.PullFile]) async {
        let parsed = await Task.detached(priority: .userInitiated) {
            files.compactMap { file in file.patch.map { (file.id, Diff.rows($0)) } }
        }.value
        for (id, lines) in parsed {
            rows[id] = lines
        }
    }
}

/// A file's header: its status, path and counts, pinned while its lines
/// scroll. Tap to fold the file.
struct DiffFileHeader: View {
    let file: GitHub.PullFile
    let folded: Bool
    let toggle: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button {
            withAnimation(Motion.toggle(reduceMotion)) { toggle() }
        } label: {
            HStack(spacing: Space.close) {
                Image(systemName: "chevron.right")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(Theme.inkDim)
                    .rotationEffect(.degrees(folded ? 0 : 90))
                VStack(alignment: .leading, spacing: Space.hair) {
                    Text(file.filename)
                        .font(.footnote.monospaced())
                        .foregroundStyle(Theme.ink)
                        .lineLimit(1)
                        .truncationMode(.head)
                    if let previous = file.previousFilename, file.status == "renamed" {
                        Text("from \(previous)")
                            .font(.caption.monospaced())
                            .foregroundStyle(Theme.inkDim)
                            .lineLimit(1)
                            .truncationMode(.head)
                    }
                }
                Spacer(minLength: Space.close)
                Text("+\(file.additions)").foregroundStyle(Theme.running)
                Text("−\(file.deletions)").foregroundStyle(Theme.failed)
            }
            .font(.caption.weight(.semibold).monospacedDigit())
            .padding(.horizontal, Space.block + 4)
            .padding(.vertical, Space.close + 2)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(.bar)
            .overlay(alignment: .bottom) { Rectangle().fill(Theme.border).frame(height: 0.5) }
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(file.filename), \(file.additions) added, \(file.deletions) removed")
        .accessibilityValue(folded ? "Folded" : "Shown")
    }
}

/// A file's lines, or why there are none to show.
struct DiffFileBody: View {
    let file: GitHub.PullFile
    let rows: [Diff.Row]?
    let threads: [GitHub.Thread]

    var body: some View {
        if file.patch == nil {
            Text(file.status == "removed" ? "File removed." : "No diff to show: binary, or too large.")
                .font(.footnote)
                .foregroundStyle(Theme.inkDim)
                .padding(.horizontal, Space.block + 4)
                .padding(.vertical, Space.block)
        } else if let rows {
            ForEach(rows) { row in
                DiffLineRow(row: row)
                ForEach(threads(at: row)) { thread in
                    DiffThread(thread: thread)
                }
            }
        } else {
            ProgressView().frame(maxWidth: .infinity).padding()
        }
    }

    /// The threads about this line: on the new side for an added or
    /// unchanged line, on the old side for a removed one.
    private func threads(at row: Diff.Row) -> [GitHub.Thread] {
        guard !threads.isEmpty else { return [] }
        return threads.filter { thread in
            guard let line = thread.line, !thread.outdated else { return false }
            if thread.side == "LEFT" {
                return row.kind == .removed && row.old == line
            }
            return row.kind != .removed && row.kind != .hunk && row.new == line
        }
    }
}

/// One line of a patch: its numbers on both sides, then the line itself,
/// tinted as added or removed. A hunk's header reads as a quiet band.
struct DiffLineRow: View {
    let row: Diff.Row
    @ScaledMetric(relativeTo: .caption2) private var gutter: CGFloat = 30

    var body: some View {
        if row.kind == .hunk {
            Text(row.text)
                .font(.caption.monospaced())
                .foregroundStyle(Theme.inkDim)
                .lineLimit(1)
                .padding(.horizontal, Space.block + 4)
                .padding(.vertical, Space.tight + 1)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.accentColor.opacity(0.07))
        } else {
            HStack(alignment: .firstTextBaseline, spacing: 0) {
                number(row.old)
                number(row.new)
                Text(sign)
                    .foregroundStyle(tint ?? Theme.inkDim)
                    .frame(width: 14)
                Text(row.text.isEmpty ? " " : row.text)
                    .foregroundStyle(row.kind == .note ? Theme.inkDim : Theme.ink)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .font(.footnote.monospaced())
            .padding(.vertical, 1)
            .padding(.trailing, Space.block)
            .background(tint.map { $0.opacity(0.12) } ?? .clear)
            .contextMenu {
                Button("Copy Line", systemImage: "doc.on.doc") { UIPasteboard.general.string = row.text }
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(accessibility)
        }
    }

    private func number(_ value: Int?) -> some View {
        Text(value.map(String.init) ?? "")
            .font(.caption2.monospacedDigit())
            .foregroundStyle(Theme.faint)
            .frame(width: gutter, alignment: .trailing)
            .padding(.trailing, Space.tight)
    }

    private var sign: String {
        switch row.kind {
        case .added: "+"
        case .removed: "−"
        default: ""
        }
    }

    private var tint: Color? {
        switch row.kind {
        case .added: Theme.running
        case .removed: Theme.failed
        default: nil
        }
    }

    private var accessibility: String {
        let what = switch row.kind {
        case .added: "Added"
        case .removed: "Removed"
        default: "Line"
        }
        let at = row.new ?? row.old
        return "\(what)\(at.map { " line \($0)" } ?? ""): \(row.text)"
    }
}

/// A review thread under the line it is about: who said what, briefly.
struct DiffThread: View {
    let thread: GitHub.Thread

    var body: some View {
        VStack(alignment: .leading, spacing: Space.tight) {
            ForEach(thread.comments.prefix(3)) { comment in
                VStack(alignment: .leading, spacing: Space.hair) {
                    Text(comment.author?.login ?? "someone")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Theme.ink)
                    Text(comment.body)
                        .font(.footnote)
                        .foregroundStyle(Theme.ink)
                        .lineLimit(4)
                }
            }
            if thread.comments.count > 3 {
                Text("\(thread.comments.count - 3) more")
                    .font(.caption)
                    .foregroundStyle(Theme.inkDim)
            }
            if thread.resolved == true {
                Label("Resolved", systemImage: "checkmark.circle")
                    .font(.caption)
                    .foregroundStyle(Theme.inkDim)
            }
        }
        .padding(Space.block)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.raised, in: .rect(cornerRadius: Radius.card))
        .overlay(RoundedRectangle(cornerRadius: Radius.card).stroke(Theme.border))
        .padding(.horizontal, Space.block)
        .padding(.vertical, Space.tight)
    }
}
