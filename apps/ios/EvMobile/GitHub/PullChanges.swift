import EvKit
import SwiftUI

/// A pull request's changes, file by file: each file's header stays at the
/// top while its lines scroll by, its hunks start with their header, and
/// each line carries its numbers on both sides, tinted as added or
/// removed. Review threads show under the line they are about. Patches
/// are parsed off the main actor, once per file.
struct PullChangesPage: View {
    let client: EvClient
    let server: URL
    let repository: GitHub.Repository
    let number: Int
    @State private var model: PullChangesModel
    @State private var folded: Set<String> = []
    @Environment(\.dynamicTypeSize) private var typeSize
    @ScaledMetric(relativeTo: .footnote) private var codeLineHeight: CGFloat = 18
    @State private var compactFileHeader = false
    @State private var inspectedFile: GitHub.PullFile?
    /// A new comment or a thread reply, being written.
    @State private var writing: CommentSheet?
    @State private var reviewing: ReviewRevision?
    /// Choosing a line to act on with an ordinary tap or the keyboard,
    /// the way in that needs no long-press (#1543).
    @State private var choosing = false
    /// The line chosen, and where a comment on it would go when it was
    /// chosen: nil there for a line that takes none.
    @State private var chosen: Chosen?
    /// The chosen line was just copied.
    @State private var copied = false

    struct Chosen: Equatable {
        let file: String
        let row: Diff.Row
        let anchor: GitHub.Anchor?
    }

    private struct CommentSheet: Identifiable {
        let target: GitHub.DraftTarget
        let code: String?

        var id: GitHub.DraftTarget {
            target
        }
    }

    private struct ReviewRevision: Identifiable {
        let id: String
    }

    init(
        client: EvClient, server: URL, repository: GitHub.Repository, number: Int,
        model: PullChangesModel? = nil, discussion: PullDiscussion? = nil
    ) {
        self.client = client
        self.server = server
        self.repository = repository
        self.number = number
        _model = State(initialValue: model ?? PullChangesModel(
            client: client,
            repository: repository,
            number: number,
            shared: discussion
        ))
    }

    var body: some View {
        ScrollViewReader { reader in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
                    if model.loaded, !model.files.isEmpty {
                        summary
                    }
                    switch model.threadsHidden {
                    case .moved: notice("The discussion changed since the files were read.", action: ("Reload", reload))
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
                                    comment: model.stale ? nil : { row in comment(on: row, in: file) },
                                    reply: reply(to:), resolution: resolution(for:),
                                    gitHub: GitHubMarkdown(
                                        address: nil,
                                        repository: repository,
                                        kind: .pull,
                                        number: number,
                                        imagePreviews: client,
                                        imageViewer: model.imageViewer,
                                        liveInlineRevisions: model.previewRevisions
                                    ),
                                    chosen: chosen?.file == file.id ? chosen?.row.id : nil,
                                    choose: choosing ? { row in choose(row, in: file) } : nil
                                )
                            }
                        } header: {
                            DiffFileHeader(
                                file: file, folded: folded.contains(file.id), compact: compactFileHeader,
                                showDetails: { inspectedFile = file },
                                toggle: {
                                    if folded.contains(file.id) {
                                        folded.remove(file.id)
                                    } else {
                                        folded.insert(file.id)
                                    }
                                }
                            )
                            .id(file.id)
                        }
                    }
                    if model.stale {
                        notice("The pull request changed while it was read.", action: ("Reload from the Top", reload))
                    } else if model.nextPageFailed {
                        notice("Couldn't load more files.", action: ("Try Again", model.retryNextPage))
                    } else if model.next != nil {
                        let ticket = model.pageTicket
                        ProgressView()
                            .frame(maxWidth: .infinity)
                            .padding()
                            .task(id: ticket) {
                                if let ticket {
                                    model.requestNextPage(ticket)
                                }
                            }
                    }
                }
            }
            .onScrollGeometryChange(for: Bool.self) { geometry in
                // budget two path lines, a counts line and padding only when
                // the viewport can still show two full lines of code.
                let height = geometry.containerSize.height - geometry.contentInsets.top - geometry.contentInsets.bottom
                return typeSize.isAccessibilitySize && height < 5 * codeLineHeight + 24
            } action: { _, compact in
                compactFileHeader = compact
            }
            .background { Theme.background.ignoresSafeArea() }
            .overlay { placeholder }
            .navigationTitle("Changes")
            .navigationSubtitle("\(repository.fullName) #\(String(number))")
            .navigationBarTitleDisplayMode(.inline)
            .refreshable { await model.load() }
            .task(id: model.shared?.receipt) { await model.projectShared() }
            .toolbar {
                if choosing {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Done") { stopChoosing() }
                            .keyboardShortcut(.escape, modifiers: [])
                            .accessibilityIdentifier("line-done")
                    }
                    lineActions
                } else if !model.files.isEmpty {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Comment on a Line", systemImage: "text.bubble") { choosing = true }
                            .accessibilityIdentifier("line-choose")
                    }
                }
                if !choosing, !model.stale, let head = model.first?.headSha {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Review", systemImage: "checkmark.bubble") { reviewing = ReviewRevision(id: head) }
                    }
                }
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
        .task { await model.open() }
        // a line chosen at the old pair is of another revision now.
        .onChange(of: model.first.map { "\($0.headSha) \($0.baseSha)" }) { chosen = nil }
        .onChange(of: chosen) { copied = false }
        .sensoryFeedback(.success, trigger: copied) { _, now in now }
        .sheet(item: $inspectedFile) { DiffFileDetails(file: $0) }
        .sheet(item: $reviewing) { revision in
            FormalReviewSheet(
                client: client, repository: repository, server: server, number: number, head: revision.id,
                isOwner: { model.shared?.ownerIsCurrent ?? true },
                refreshHead: { await model.refreshReviewHead() },
                refreshDiscussion: {
                    await model.reloadThreads()
                    guard let shared = model.shared, shared.eligibleRevision != nil else { return nil }
                    return shared.shown.value?.headSha
                }
            )
        }
        .sheet(item: $writing) { comment in
            WriteSheet(client: client, repository: repository, target: comment.target, lineContext: comment.code) { _ in
                Task { await model.reloadThreads() }
            }
        }
    }

    private func resolution(for thread: PullChangesModel.ThreadPreview) -> ThreadResolutionControl? {
        guard let shared = model.shared else { return nil }
        let ticket = model.structuralPlacementTicket
        return ThreadResolutionControl(discussion: shared, root: thread.id, target: thread.resolutionTarget) {
            ticket != nil && ticket == model.structuralPlacementTicket
        }
    }

    private func reply(to thread: Int) {
        let target = GitHub.DraftTarget(
            server: server, repository: repository, purpose: "reply", kind: .pull,
            number: number, commentId: thread
        )
        writing = CommentSheet(target: target, code: nil)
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
    private func notice(_ text: String, action: (title: String, perform: () -> Void)? = nil) -> some View {
        HStack(spacing: Space.close) {
            Image(systemName: action == nil ? "text.bubble" : "arrow.triangle.2.circlepath")
                .foregroundStyle(Theme.inkDim)
            Text(text)
                .font(.footnote)
                .foregroundStyle(Theme.inkDim)
            Spacer(minLength: Space.close)
            if let action {
                Button(action: action.perform) {
                    Text(action.title)
                        .font(.footnote.weight(.semibold))
                        .hitTarget(.trailing)
                }
            }
        }
        .padding(.horizontal, Space.block + 4)
        .padding(.vertical, Space.block)
    }

    private func reload() {
        Task { await model.load() }
    }

    @ViewBuilder private var placeholder: some View {
        if let error = model.error, model.files.isEmpty {
            ContentUnavailableView {
                Label("Could Not Load Changes", systemImage: "exclamationmark.triangle")
            } description: {
                Text(error.summary).errorDetail(error)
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
}

extension PullChangesPage {
    /// Starts a review comment on `row`, from its menu or once chosen:
    /// the model says where it goes, at the pair on screen.
    private func comment(on row: Diff.Row, in file: GitHub.PullFile) {
        guard let anchor = model.anchor(for: row, path: file.path) else { return }
        write(at: anchor, code: row.text)
    }

    private func write(at anchor: GitHub.Anchor, code: String) {
        // the same guard for every way in: a line of a pair no longer on
        // screen is not written about.
        guard model.holds(anchor) else { return }
        let target = GitHub.DraftTarget(
            server: client.endpoint.baseURL, repository: repository, purpose: "line-comment", kind: .pull,
            number: number, anchor: anchor
        )
        let preview = Excerpt.head(of: code, lines: 2, bytes: 509) ?? code
        writing = CommentSheet(target: target, code: preview)
    }

    private func choose(_ row: Diff.Row, in file: GitHub.PullFile) {
        let next = Chosen(file: file.id, row: row, anchor: model.anchor(for: row, path: file.path))
        chosen = chosen == next ? nil : next
    }

    private func stopChoosing() {
        choosing = false
        chosen = nil
    }

    /// What can be done with the chosen line, along the bottom as a
    /// selection's actions are: the line, Copy, and Comment where the
    /// line takes one. Unchosen, it says what to do.
    @ToolbarContentBuilder private var lineActions: some ToolbarContent {
        ToolbarItem(placement: .bottomBar) {
            Text(lineStatus)
                .font(.subheadline)
                .lineLimit(1)
                .accessibilityValue(lineSide)
                .accessibilityIdentifier("line-status")
        }
        ToolbarSpacer(.flexible, placement: .bottomBar)
        ToolbarItem(placement: .bottomBar) {
            Button(copied ? "Copied" : "Copy Line", systemImage: copied ? "checkmark" : "doc.on.doc") {
                guard let chosen else { return }
                UIPasteboard.general.string = chosen.row.text
                copied = true
            }
            .disabled(chosen == nil)
            .keyboardShortcut("c", modifiers: .command)
            .accessibilityIdentifier("line-copy")
        }
        ToolbarItem(placement: .bottomBar) {
            Button("Comment", systemImage: "text.bubble") {
                if let chosen, let anchor = chosen.anchor {
                    write(at: anchor, code: chosen.row.text)
                }
            }
            .disabled(chosen?.anchor.map(model.holds) != true)
            .keyboardShortcut(.defaultAction)
            .accessibilityIdentifier("line-comment")
        }
    }

    private var lineSide: String {
        switch chosen?.row.kind {
        case .added: "Added"
        case .removed: "Removed"
        default: ""
        }
    }

    /// What the bar says: which line is chosen, or how to choose one, or
    /// why the chosen one takes no comment.
    private var lineStatus: String {
        guard let chosen else { return "Tap a line" }
        let line = (chosen.row.new ?? chosen.row.old).map { "Line \($0)" } ?? "Line"
        if chosen.anchor.map(model.holds) != true {
            return "\(line) · Reload to comment"
        }
        return line
    }
}

/// A file's header: its status, path and counts, pinned while its lines
/// scroll. Tap to fold the file.
struct DiffFileHeader: View {
    let file: GitHub.PullFile
    let folded: Bool
    var compact = false
    let showDetails: () -> Void
    let toggle: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        if typeSize.isAccessibilitySize {
            accessibleHeader
        } else {
            regularHeader
        }
    }

    private var regularHeader: some View {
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

    private var previousPath: String? {
        file.status == "renamed" ? file.previousPath : nil
    }

    private var counts: String {
        "\(file.additions) added, \(file.deletions) removed"
    }

    private var fileDescription: String {
        if let previousPath {
            return "\(file.path), renamed from \(previousPath), \(counts)"
        }
        return "\(file.path), \(counts)"
    }

    private var accessibleHeader: some View {
        VStack(alignment: .leading, spacing: Space.hair) {
            if compact || previousPath != nil {
                pathPreview(lines: compact ? 1 : 2)
            } else {
                ViewThatFits(in: .horizontal) {
                    pathButton(lines: 1, idealWidth: true)
                    pathPreview(lines: 2)
                }
            }
            if !compact {
                HStack(spacing: Space.close) {
                    Text("+\(file.additions)").foregroundStyle(Theme.running)
                    Text("−\(file.deletions)").foregroundStyle(Theme.failed)
                }
                .font(.caption.weight(.semibold).monospacedDigit())
                .lineLimit(1)
                .accessibilityHidden(true)
            }
        }
        .padding(.horizontal, Space.block)
        .padding(.vertical, Space.close)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.bar)
        .overlay(alignment: .bottom) { Rectangle().fill(Theme.border).frame(height: 0.5) }
    }

    private func pathPreview(lines: Int) -> some View {
        HStack(spacing: Space.hair) {
            pathButton(lines: lines)
            Button(action: showDetails) {
                Image(systemName: "info.circle")
                    .frame(minWidth: 44, minHeight: 44)
                    .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("File details for \((file.path as NSString).lastPathComponent)")
            .accessibilityIdentifier("diff-file-details-\(file.id)")
        }
    }

    private func pathButton(lines: Int, idealWidth: Bool = false) -> some View {
        Button {
            withAnimation(Motion.toggle(reduceMotion)) { toggle() }
        } label: {
            HStack(spacing: Space.close) {
                Image(systemName: "chevron.right")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(Theme.inkDim)
                    .rotationEffect(.degrees(folded ? 0 : 90))
                Text(file.path)
                    .font(.footnote.monospaced())
                    .foregroundStyle(Theme.ink)
                    .lineLimit(lines)
                    .truncationMode(.head)
                    .fixedSize(horizontal: idealWidth, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(fileDescription)
        .accessibilityValue(folded ? "Folded" : "Shown")
    }
}

struct DiffFileDetails: View {
    let file: GitHub.PullFile
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: Space.block) {
                    path(file.path, title: "Current path", id: "diff-current-path")
                    if file.status == "renamed", let previousPath = file.previousPath {
                        path(previousPath, title: "Previous path", id: "diff-previous-path")
                    }
                    Text("\(file.additions) added, \(file.deletions) removed")
                        .font(.subheadline)
                        .foregroundStyle(Theme.inkDim)
                }
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(Space.block)
            }
            .background { Theme.background.ignoresSafeArea() }
            .navigationTitle("File Details")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Close") { dismiss() }
                }
            }
        }
    }

    private func path(_ value: String, title: LocalizedStringKey, id: String) -> some View {
        DisclosureGroup {
            Text(value)
                .font(.footnote.monospaced())
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.top, Space.close)
        } label: {
            VStack(alignment: .leading, spacing: Space.hair) {
                Text(title).font(.caption.weight(.semibold)).foregroundStyle(Theme.inkDim)
                Text((value as NSString).lastPathComponent)
                    .font(.footnote.monospaced())
                    .foregroundStyle(Theme.ink)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(.rect)
            .accessibilityElement(children: .combine)
            .accessibilityAction(named: Text("Copy Path")) { UIPasteboard.general.string = value }
            .contextMenu {
                Button("Copy Path", systemImage: "document.on.document") { UIPasteboard.general.string = value }
            }
        }
        .accessibilityIdentifier("\(id)-toggle")
    }
}
