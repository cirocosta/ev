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
    @State private var model: PullChangesModel
    @State private var folded: Set<String> = []
    /// A comment on a line, being written.
    @State private var writing: GitHub.DraftTarget?

    init(client: EvClient, repository: GitHub.Repository, number: Int, model: PullChangesModel? = nil) {
        self.client = client
        self.repository = repository
        self.number = number
        _model = State(initialValue: model ?? PullChangesModel(client: client, repository: repository, number: number))
    }

    var body: some View {
        ScrollViewReader { reader in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
                    if model.loaded, !model.files.isEmpty {
                        summary
                    }
                    switch model.threadsHidden {
                    case .moved: notice("The discussion changed since the files were read.", action: "Reload")
                    case .unchecked: notice(
                            "Threads are on the conversation page: this server cannot place them on lines."
                        )
                    case nil: EmptyView()
                    }
                    ForEach(model.files) { file in
                        Section {
                            if !folded.contains(file.id) {
                                DiffFileBody(
                                    file: file, rows: model.rows[file.id], threads: model.threads[file.path] ?? [:],
                                    comment: commenting.map { pinned in { row in comment(on: row, in: file, pinned) } }
                                )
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
                    if model.stale {
                        notice("The pull request changed while it was read.", action: "Reload from the Top")
                    } else if model.next != nil {
                        ProgressView()
                            .frame(maxWidth: .infinity)
                            .padding()
                            .task(id: "\(model.next ?? 0)/\(model.refreshing)") { await model.more() }
                    }
                }
            }
            .background { Theme.background.ignoresSafeArea() }
            .overlay { placeholder }
            .navigationTitle("Changes")
            .navigationSubtitle("\(repository.fullName) #\(String(number))")
            .navigationBarTitleDisplayMode(.inline)
            .refreshable { await model.load() }
            .toolbar {
                if model.files.count > 1 {
                    ToolbarItem(placement: .topBarTrailing) {
                        Menu {
                            ForEach(model.files) { file in
                                Button((file.path as NSString).lastPathComponent) {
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
            if !model.loaded {
                await model.load()
            }
        }
        .sheet(item: $writing) { target in
            WriteSheet(client: client, repository: repository, target: target) { _ in
                Task { await model.reloadThreads() }
            }
        }
    }

    /// The pair the diff was read at, while a comment can be anchored to
    /// it: not once the pull request moved on.
    private var commenting: GitHub.PullFiles? {
        model.stale ? nil : model.first
    }

    private var summary: some View {
        let files = model.files
        let count = model.first?.changedFiles ?? files.count
        let added = model.first?.additions ?? files.reduce(0) { $0 + $1.additions }
        let removed = model.first?.deletions ?? files.reduce(0) { $0 + $1.deletions }
        return HStack(spacing: Space.close) {
            Text("\(count) \(count == 1 ? "file" : "files") changed")
                .foregroundStyle(Theme.ink)
            Text("+\(added)").foregroundStyle(Theme.running)
            Text("−\(removed)").foregroundStyle(Theme.failed)
        }
        .font(.subheadline.weight(.semibold).monospacedDigit())
        .padding(.horizontal, Space.block + 4)
        .padding(.vertical, Space.block)
    }

    /// A line that says the page and the pull request no longer agree, and
    /// the way back to a consistent read.
    private func notice(_ text: String, action: String? = nil) -> some View {
        HStack(spacing: Space.close) {
            Image(systemName: action == nil ? "text.bubble" : "arrow.triangle.2.circlepath")
                .foregroundStyle(Theme.inkDim)
            Text(text)
                .font(.footnote)
                .foregroundStyle(Theme.inkDim)
            Spacer(minLength: Space.close)
            if let action {
                Button(action) { Task { await model.load() } }
                    .font(.footnote.weight(.semibold))
            }
        }
        .padding(.horizontal, Space.block + 4)
        .padding(.vertical, Space.block)
    }

    @ViewBuilder private var placeholder: some View {
        if let error = model.error, model.files.isEmpty {
            ContentUnavailableView {
                Label("Could Not Load Changes", systemImage: "exclamationmark.triangle")
            } description: {
                Text(error)
            } actions: {
                Button("Try Again") { Task { await model.load() } }
            }
        } else if !model.loaded {
            ProgressView()
        } else if model.files.isEmpty {
            ContentUnavailableView(
                "No Changes",
                systemImage: "doc",
                description: Text("This pull request changes no files.")
            )
        }
    }

    /// Starts a review comment on `row`: an added or unchanged line by its
    /// new number on the right, a removed one by its old number on the left,
    /// on the head and base the diff was read at.
    private func comment(on row: Diff.Row, in file: GitHub.PullFile, _ pinned: GitHub.PullFiles) {
        let at = { (side: String, line: Int) in
            GitHub.Anchor(path: file.path, side: side, line: line, commit: pinned.headSha, base: pinned.baseSha)
        }
        let anchor: GitHub.Anchor? = switch row.kind {
        case .removed: row.old.map { at("LEFT", $0) }
        case .added, .context: row.new.map { at("RIGHT", $0) }
        default: nil
        }
        guard let anchor else { return }
        writing = GitHub.DraftTarget(
            server: client.endpoint.baseURL, repository: repository, purpose: "line-comment", kind: .pull,
            number: number, anchor: anchor
        )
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
                    Text(file.path)
                        .font(.footnote.monospaced())
                        .foregroundStyle(Theme.ink)
                        .lineLimit(1)
                        .truncationMode(.head)
                    if let previous = file.previousPath, file.status == "renamed" {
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
        .accessibilityLabel("\(file.path), \(file.additions) added, \(file.deletions) removed")
        .accessibilityValue(folded ? "Folded" : "Shown")
    }
}

/// A file's lines, or why there are none to show.
struct DiffFileBody: View {
    let file: GitHub.PullFile
    let rows: [Diff.Row]?
    /// The file's threads by place, indexed once per discussion read.
    let threads: [PullChangesModel.Place: [GitHub.Thread]]
    /// Starts a comment on a line; nil where none can be written.
    var comment: ((Diff.Row) -> Void)?

    var body: some View {
        if file.patch == nil {
            Text(file
                .patchState == "too_large" ? "This file's diff is too large to show." :
                "No diff to show for this file.")
                .font(.footnote)
                .foregroundStyle(Theme.inkDim)
                .padding(.horizontal, Space.block + 4)
                .padding(.vertical, Space.block)
        } else if let rows {
            ForEach(rows) { row in
                DiffLineRow(row: row, comment: comment.map { start in { start(row) } })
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
        switch row.kind {
        case .removed: return row.old.flatMap { threads[.init(side: "LEFT", line: $0)] } ?? []
        case .added, .context: return row.new.flatMap { threads[.init(side: "RIGHT", line: $0)] } ?? []
        default: return []
        }
    }
}

/// One line of a patch: its numbers on both sides, then the line itself,
/// tinted as added or removed. A hunk's header reads as a quiet band.
struct DiffLineRow: View {
    let row: Diff.Row
    /// Starts a review comment on this line; nil where none can be written.
    var comment: (() -> Void)?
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
            // code is no language: typeset as English, a wrapped line
            // was hyphenated, as `error.-` then `code`.
            .typesettingLanguage(.explicit(Locale.Language(identifier: "zxx")))
            .padding(.vertical, 1)
            .padding(.trailing, Space.block)
            .background(tint.map { $0.opacity(0.12) } ?? .clear)
            .contextMenu {
                if let comment, let line = row.new ?? row.old {
                    Button("Comment on Line \(line)", systemImage: "text.bubble", action: comment)
                }
                Button("Copy Line", systemImage: "doc.on.doc") { UIPasteboard.general.string = row.text }
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(accessibility)
        }
    }

    private func number(_ value: Int?) -> some View {
        Text(value.map(String.init) ?? "")
            .font(.caption2.monospacedDigit())
            // a line number is read to refer to the code: quiet, not faint.
            .foregroundStyle(Theme.inkDim)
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

    static func inline(_ body: String) -> AttributedString {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        return (try? AttributedString(markdown: body, options: options)) ?? AttributedString(body)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: Space.tight) {
            ForEach(thread.comments.prefix(3)) { comment in
                VStack(alignment: .leading, spacing: Space.hair) {
                    Text(comment.author?.login ?? "someone")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Theme.ink)
                    // inline Markdown, as GitHub shows it: code spans,
                    // emphasis and links, not their marks.
                    Text(Self.inline(comment.body))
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
