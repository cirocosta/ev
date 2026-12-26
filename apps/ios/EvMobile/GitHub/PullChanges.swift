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

/// A file's lines, or why there are none to show.
struct DiffFileBody: View {
    let file: GitHub.PullFile
    let rows: [Diff.Row]?
    /// The file's threads by place, indexed once per discussion read.
    let threads: [PullChangesModel.Place: [PullChangesModel.ThreadPreview]]
    /// Starts a comment on a line; nil where none can be written.
    var comment: ((Diff.Row) -> Void)?
    var reply: ((Int) -> Void)?
    var resolution: ((PullChangesModel.ThreadPreview) -> ThreadResolutionControl?)?
    var gitHub: GitHubMarkdown?
    /// The id of the row chosen in this file, if one is.
    var chosen: Int?
    /// Chooses a line by tap; nil while lines are not being chosen.
    var choose: ((Diff.Row) -> Void)?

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
                DiffLineRow(
                    row: row, comment: comment.map { start in { start(row) } },
                    chosen: chosen == row.id, choose: choose.map { pick in { pick(row) } }
                )
                ForEach(threads(at: row)) { thread in
                    DiffThread(
                        thread: thread,
                        reply: reply.map { start in { start(thread.id) } },
                        resolution: resolution?(thread),
                        gitHub: gitHub
                    )
                }
            }
        } else {
            ProgressView().frame(maxWidth: .infinity).padding()
        }
    }

    /// The threads about this line: on the new side for an added or
    /// unchanged line, on the old side for a removed one.
    private func threads(at row: Diff.Row) -> [PullChangesModel.ThreadPreview] {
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
    /// This line is the one chosen to act on.
    var chosen = false
    /// Chooses this line; nil while lines are not being chosen, when the
    /// row stays plain text, as quiet as without the mode.
    var choose: (() -> Void)?
    @ScaledMetric(relativeTo: .caption2) private var gutter: CGFloat = 30
    @Environment(\.dynamicTypeSize) private var typeSize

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
        } else if let choose, line != nil {
            // a button while choosing: a tap, Full Keyboard Access and
            // VoiceOver all reach it, and a drag still scrolls.
            Button(action: choose) { content.contentShape(.rect) }
                .buttonStyle(.plain)
                .accessibilityAddTraits(chosen ? .isSelected : [])
                .accessibilityActions { actions }
        } else {
            content
        }
    }

    /// Its number, by which it is spoken of: the new side's, else the old.
    private var line: Int? {
        row.kind == .note ? nil : row.new ?? row.old
    }

    private var content: some View {
        Group {
            if typeSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: Space.hair) {
                    if !metadata.isEmpty {
                        Text(metadata)
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(tint ?? Theme.inkDim)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    code
                }
                .padding(.leading, Space.close)
                .padding(.vertical, Space.tight)
            } else {
                HStack(alignment: .firstTextBaseline, spacing: 0) {
                    number(row.old)
                    number(row.new)
                    Text(sign)
                        .foregroundStyle(tint ?? Theme.inkDim)
                        .frame(width: 14)
                    code
                }
            }
        }
        .font(.footnote.monospaced())
        // code is no language: typeset as English, a wrapped line
        // was hyphenated, as `error.-` then `code`.
        .typesettingLanguage(.explicit(Locale.Language(identifier: "zxx")))
        .padding(.vertical, 1)
        .padding(.trailing, typeSize.isAccessibilitySize ? Space.close : Space.block)
        .background(tint.map { $0.opacity(0.12) } ?? .clear)
        .overlay(alignment: .leading) {
            if chosen {
                Rectangle().fill(Color.accentColor).frame(width: 3)
            }
        }
        .contextMenu {
            if let comment, let line {
                Button("Comment on Line \(line)", systemImage: "text.bubble", action: comment)
            }
            Button("Copy Line", systemImage: "doc.on.doc", action: copy)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(accessibility)
        .accessibilityActions { actions }
    }

    private var code: some View {
        Text(row.text.isEmpty ? " " : row.text)
            .foregroundStyle(row.kind == .note ? Theme.inkDim : Theme.ink)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var sideNumbers: [String] {
        guard row.kind != .note else { return [] }
        return [row.old.map { "Old \($0)" }, row.new.map { "New \($0)" }].compactMap(\.self)
    }

    private var metadata: String {
        (sideNumbers + (sign.isEmpty ? [] : [sign])).joined(separator: "  ")
    }

    /// The menu's actions, named, for VoiceOver's actions rotor: none of
    /// them needs a long-press to find.
    @ViewBuilder private var actions: some View {
        if let comment, let line {
            Button("Comment on Line \(line)", action: comment)
        }
        Button("Copy Line", action: copy)
    }

    private func copy() {
        UIPasteboard.general.string = row.text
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
        case .added: "Added line"
        case .removed: "Removed line"
        default: "Line"
        }
        let sides = sideNumbers.isEmpty ? "" : ", " + sideNumbers.joined(separator: ", ")
        return "\(what)\(line.map { " \($0)" } ?? "")\(sides): \(row.text)"
    }
}

/// A review thread under the line it is about: who said what, briefly.
struct DiffThread: View {
    let thread: PullChangesModel.ThreadPreview
    var reply: (() -> Void)?
    var resolution: ThreadResolutionControl?
    var gitHub: GitHubMarkdown?
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        VStack(alignment: .leading, spacing: Space.tight) {
            if let root = thread.root {
                preview(root)
            }
            if thread.omittedReplies > 0 {
                let count = thread.omittedReplies
                Text("\(count) earlier \(count == 1 ? "reply" : "replies")")
                    .font(.caption)
                    .foregroundStyle(Theme.inkDim)
            }
            ForEach(thread.replies) { comment in
                preview(comment)
            }
            if thread.resolved || reply != nil || resolution != nil {
                let layout = typeSize.isAccessibilitySize
                    ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout())
                layout {
                    if thread.resolved {
                        Label("Resolved", systemImage: "checkmark.circle")
                            .font(.caption)
                            .foregroundStyle(Theme.inkDim)
                    }
                    if !typeSize.isAccessibilitySize {
                        Spacer(minLength: 0)
                    }
                    if let reply {
                        Button(action: reply) {
                            Text("Reply")
                                .font(.footnote.weight(.semibold))
                                .frame(minWidth: 44, minHeight: 44)
                                .contentShape(.rect)
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(Color.accentColor)
                        .accessibilityIdentifier("reply-to-thread-\(thread.id)")
                    }
                    resolution
                }
            }
        }
        .padding(Space.block)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.raised, in: .rect(cornerRadius: Radius.card))
        .overlay(RoundedRectangle(cornerRadius: Radius.card).stroke(Theme.border))
        .padding(.horizontal, Space.block)
        .padding(.vertical, Space.tight)
    }

    private func preview(_ comment: PullChangesModel.ThreadPreview.Comment) -> some View {
        VStack(alignment: .leading, spacing: Space.hair) {
            Text(comment.author)
                .font(.caption.weight(.semibold))
                .foregroundStyle(Theme.ink)
            if let gitHub {
                gitHub.photos(
                    "",
                    source: .init(.inline, id: comment.id),
                    revision: GitHubImageProof.currentRevision(
                        comment.previewRevision,
                        id: comment.id,
                        live: gitHub.liveInlineRevisions
                    ),
                    excerpt: comment.text
                ) {
                    GitHubPhotoProse(text: comment.text)
                        .font(.footnote)
                        .foregroundStyle(Theme.ink)
                        .lineLimit(4)
                }
            } else {
                Text(MarkdownText.imageLinks(comment.text)).font(.footnote).lineLimit(4)
            }
        }
    }
}
