import EvKit
import SwiftUI

/// An issue or pull request: its description and discussion, and what
/// the server's account may do with it.
struct ItemPage: View {
    let client: EvClient
    let server: URL
    let repository: GitHub.Repository
    let kind: GitHub.Kind
    let number: Int
    let start: (URL, EvClient.Repository, String?, [EvClient.GitHubIssueInput]) -> Void
    /// Where the detail comes from: the server, or a fixture.
    var fetch: (() async throws -> GitHub.Detail)?
    /// A gallery read through the same reconciliation as a pull gesture.
    var refreshRequest: Int?
    var discussion: PullDiscussion?
    private var displayed: GitHub.Retained<GitHub.Detail> { discussion?.shown ?? shown }
    /// The last good read and how current it is; a late answer of an
    /// earlier read is fenced off. Given only by a fixture.
    @State var shown = GitHub.Retained<GitHub.Detail>()
    @State private var writing: GitHub.DraftTarget?
    @State var editingLabels: IssueLabels?
    @State var loadingLabels = false
    @State var labelNotice: ErrorText?
    @State private var readyBusy = false
    @State private var readyNotice: String?
    @State private var merges = GitHub.MergeEvidence()
    @State private var description = GitHubDescription()
    @State private var conversation = GitHubDiscussion()
    @Environment(\.githubCapabilities) var capabilities

    var detail: GitHub.Detail? {
        displayed.value
    }

    var body: some View {
        ScrollViewReader { proxy in
            itemList
                .toolbar {
                    toolbar { anchor in
                        // comments and reviews are identified by their List cell.
                        switch anchor {
                        case let .comment(id): proxy.scrollTo(GitHubDiscussion.Cell.header(.comment(id)), anchor: .top)
                        case let .review(id): proxy.scrollTo(GitHubDiscussion.Cell.header(.review(id)), anchor: .top)
                        case .thread: proxy.scrollTo(anchor, anchor: .top)
                        }
                    }
                }
        }
    }

    private var itemList: some View {
        let owner = descriptionOwner
        let projection = description.project(descriptionRoot, owner: owner)
        return List {
            if case let .stale(checked, reason) = displayed.phase {
                GitHubStaleStatus(checked: checked, reason: reason) { await load() }
            }
            if let detail {
                let gitHub = markdown(for: detail.item)
                Section {
                    header(detail)
                        .readingWidth()
                        .workItemInsets(top: Space.block, bottom: Space.block)
                        .listRowSeparator(.hidden)
                    if kind == .issue {
                        gitHub.photos(detail.item.body ?? "", source: .init(.description), revision: detail.item.previewRevision, expanded: GitHubDescription.expandedSources(projection.rows)) {
                            descriptionRows(projection.rows, owner: owner, gitHub: gitHub)
                        }
                    }
                }
                .listRowBackground(Color.clear)
                if kind == .pull {
                    pullSection(detail)
                    Section {
                        gitHub.photos(detail.item.body ?? "", source: .init(.description), revision: detail.item.previewRevision, expanded: GitHubDescription.expandedSources(projection.rows)) {
                            descriptionRows(projection.rows, owner: owner, gitHub: gitHub)
                        }
                    }
                        .listRowBackground(Color.clear)
                }
                if let reviews = detail.reviews, !reviews.isEmpty {
                    Section {
                        ForEach(conversation.reviewCells) { cell in
                            discussionCell(cell, owner: owner, gitHub: gitHub)
                        }
                    } header: {
                        sectionTitle("Reviews")
                    }
                    .listRowBackground(Color.clear)
                }
                if let threads = detail.threads, !threads.isEmpty {
                    Section {
                        ForEach(threads) { thread in
                            ThreadRow(thread: thread, gitHub: gitHub, discussion: discussion) {
                                writing = target("reply", commentId: thread.id)
                            }
                            .readingWidth()
                            .workItemInsets()
                            .id(DiscussionAnchor.thread(thread.id))
                        }
                    } header: {
                        sectionTitle("Review threads")
                    }
                    .listRowBackground(Color.clear)
                }
                Section {
                    ForEach(conversation.commentCells) { cell in
                        discussionCell(cell, owner: owner, gitHub: gitHub)
                    }
                    if !detail.complete {
                        Text("Older comments were not all read.")
                            .font(.footnote)
                            .foregroundStyle(Theme.inkDim)
                            .workItemInsets()
                    }
                } header: {
                    sectionTitle(detail.comments.isEmpty ? "No comments yet" : "Conversation")
                }
                .listRowBackground(Color.clear)
            } else if case let .gone(reason) = displayed.phase {
                GitHubGone(reason: reason) { await load() }
            } else if case let .failed(error) = displayed.phase {
                ContentUnavailableView {
                    Label("Could Not Load", systemImage: "exclamationmark.triangle")
                } description: {
                    Text(error.summary).errorDetail(error)
                } actions: {
                    Button("Try Again") { Task { await load() } }
                }
                .listRowBackground(Color.clear)
            }
        }
        .listStyle(.plain)
        .environment(\.defaultMinListRowHeight, 0)
        .listSectionSpacing(Space.block)
        .scrollContentBackground(.hidden)
        .background { Theme.background.ignoresSafeArea() }
        .overlay {
            if displayed.phase == .loading {
                ProgressView()
            }
        }
        .onChange(of: displayed.phase) { old, new in GitHub.ReadFreshness.announce(from: old, to: new) }
        .navigationTitle("#\(String(number))")
        .navigationSubtitle(repository.fullName)
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await load() }
        .task(id: refreshRequest) {
            if let discussion { await discussion.open() }
            else { await load() }
        }
        .onChange(of: discussion?.receipt) {
            description.reconcileRoot(descriptionRoot, owner: descriptionOwner)
        }
        // both the page's own read and a shared pull discussion land here,
        // so ordinary comments show as soon as a read is applied.
        .onChange(
            of: DiscussionRead(owner: owner, phase: displayed.phase), initial: true
        ) {
            conversation.show(detail, page: descriptionOwner)
        }
        .task(id: conversation.discovery) { [discovery = conversation.discovery] in
            guard let discovery else { return }
            let found = await GitHubDiscussion.discover(discovery.candidates)
            guard !Task.isCancelled else { return }
            conversation.adopt(found, for: discovery)
        }
        .task(id: conversation.work) { [work = conversation.work] in
            guard let work, let detail else { return }
            let rows = await GitHubDescription.prepare(work.request.source, gitHub: markdown(for: detail.item))
            guard !Task.isCancelled else { return }
            conversation.install(rows, for: work)
        }
        .task(id: projection.pending) {
            guard let request = projection.pending, let detail else { return }
            let rows = await GitHubDescription.prepare(request.source, gitHub: markdown(for: detail.item))
            guard !Task.isCancelled,
                  description.project(descriptionRoot, owner: descriptionOwner).pending == request
            else { return }
            description.install(rows, for: request)
        }
        .task(id: displayed.phase) {
            guard displayed.isCurrent, let detail else { return }
            await MarkdownText.prepare(GitHubMarkdown.discussionHead(detail), gitHub: markdown(for: detail.item))
        }
        .sheet(item: $editingLabels) { initial in
            GitHubLabelPicker(
                selected: initial.names, confirmTitle: "Apply",
                load: { try await client.githubLabels(repository, page: $0) },
                confirm: { try await applyLabels($0, from: initial.names) }
            )
        }
        .alert("Issue Labels", isPresented: Binding(
            get: { labelNotice != nil }, set: {
                if !$0 {
                    labelNotice = nil
                }
            }
        )) {
            Button("OK") { labelNotice = nil }
        } message: {
            Text(labelNotice?.summary ?? "")
        }
        .sheet(item: $writing) { target in
            WriteSheet(
                client: client, repository: repository, target: target, base: base(for: target)
            ) { _ in
                Task {
                    await client.forgetGitHubOpen(
                        GitHub.ListQuery(server: server, repository: repository, kind: kind, state: "open")
                    )
                    await load(afterWrite: true)
                }
            }
        }
    }

    private func reviewedCommit(_ sha: String, current: String?) -> some View {
        let short = String(sha.prefix(12))
        let differs = current.map { sha.caseInsensitiveCompare($0) != .orderedSame } ?? false
        return Text(differs ? "Reviewed \(short) · Different from current head" : "Reviewed \(short)")
            .font(.caption)
            .foregroundStyle(Theme.inkDim)
            .accessibilityLabel(differs ? "Reviewed commit, different from current head" : "Reviewed commit")
            .accessibilityValue(sha)
            .accessibilityIdentifier("conversation-review-commit")
            .contextMenu {
                Button("Copy Commit", systemImage: "document.on.document") { UIPasteboard.general.string = sha }
            }
    }

    @ToolbarContentBuilder
    private func toolbar(jump: @escaping (DiscussionAnchor) -> Void) -> some ToolbarContent {
        if let detail {
            ToolbarItem(placement: .bottomBar) {
                if detail.item.actions?.comment ?? true {
                    Button {
                        writing = target("comment")
                    } label: {
                        HStack(spacing: Space.tight) {
                            Image(systemName: "text.bubble").accessibilityHidden(true)
                            Text("Comment")
                        }
                    }
                    .accessibilityIdentifier("comment-button")
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                // edits and state changes follow from the item as read: a
                // read that is not current offers none of them.
                let current = displayed.isCurrent
                Menu("Actions", systemImage: "ellipsis") {
                    if let first = discussionStart(detail) {
                        Button("Jump to Discussion", systemImage: "text.bubble") { jump(first) }
                            .accessibilityIdentifier("jump-to-discussion")
                    }
                    if current, kind == .issue, let issue = issueLink(detail) {
                        Button("Plan a fix", systemImage: "checklist") {
                            start(
                                server, issue.repository,
                                "/plan\nPlan how to address \(issue.input.url.absoluteString).",
                                capabilities.contains(.issueInputs) ? [issue.input] : []
                            )
                        }
                        .accessibilityIdentifier("plan-issue-fix")
                    }
                    issueLabelAction(detail.viewer)
                    readyAction(detail, current: current)
                    if current, detail.item.actions?.edit == true {
                        Button("Edit", systemImage: "pencil") { writing = target("edit-item") }
                    }
                    if current, detail.item.actions?.close == true {
                        Button("Close", systemImage: "xmark.circle") { writing = target("state-closed") }
                    }
                    if current, detail.item.actions?.reopen == true {
                        Button("Reopen", systemImage: "arrow.uturn.backward.circle") {
                            writing = target("state-open")
                        }
                    }
                    if let url = detail.item.htmlUrl.flatMap(URL.init(string:)) {
                        Link(destination: url) { Label("Open on GitHub", systemImage: "safari") }
                    }
                }
                .accessibilityIdentifier("item-actions")
            }
        }
    }

    @ViewBuilder
    private func readyAction(_ detail: GitHub.Detail, current: Bool) -> some View {
        if kind == .pull, capabilities.contains(.pullReady) {
            let key = target("pull-ready")
            if let pending = Drafts.shared.all[key]?.submission {
                Button("Check Status", systemImage: "arrow.clockwise") {
                    Task { await updateReady(key, pending: pending.operation, eligibility: nil) }
                }.disabled(readyBusy)
            } else if current, detail.item.state == "draft", let eligibility = detail.ready {
                Button("Ready for Review", systemImage: "checkmark.circle") {
                    Task { await updateReady(key, pending: nil, eligibility: eligibility) }
                }.disabled(readyBusy)
            }
        }
    }

    private func updateReady(
        _ key: GitHub.DraftTarget, pending: GitHub.Operation?, eligibility: GitHub.ReadyEligibility?
    ) async {
        guard !readyBusy, capabilities.contains(.pullReady) else { return }
        readyBusy = true
        defer { readyBusy = false }
        let drafts = Drafts.shared
        func receive(_ status: GitHub.OperationStatus, for operation: GitHub.Operation) async {
            guard status.id == operation.id, drafts.all[key]?.submission?.operation.id == operation.id else {
                readyNotice = "Outcome unconfirmed. Check Status to verify."
                return
            }
            _ = drafts.settle(key, status)
            switch status.phase {
            case "applied":
                readyNotice = status.receipt?.readyOutcome == "already_ready" ? "Already ready" : "Ready on GitHub"
                // Never project a historical receipt as current PR state.
                await client.forgetGitHubOpenPulls(repository)
                await load(afterWrite: true)
            case "rejected":
                readyNotice = status.error?.message ?? "GitHub declined the action."
                drafts.remove(key)
            default:
                readyNotice = "Outcome unconfirmed. Check Status to verify."
            }
        }
        do {
            if let pending {
                let status = try await client.githubReadyStatus(pending.id)
                await receive(status, for: pending)
            } else if let eligibility, displayed.isCurrent, drafts.all[key]?.submission == nil,
                      detail?.ready?.pullNodeId == eligibility.pullNodeId,
                      detail?.ready?.viewerNodeId == eligibility.viewerNodeId {
                try await drafts.submit(key, base: nil, make: { id in
                    var operation = GitHub.Operation.markReady(number: number, eligibility: eligibility)
                    operation.id = id
                    return operation
                }, deliver: { operation in
                    do {
                        let status = try await client.githubSubmit(repository, operation)
                        await receive(status, for: operation)
                    } catch {
                        readyNotice = "Outcome unconfirmed. Check Status to verify."
                    }
                })
            }
        } catch {
            readyNotice = "Could not verify the operation. No retry was sent."
        }
    }

    private func pullSection(_ detail: GitHub.Detail) -> some View {
        Section {
            if let readyNotice {
                Text(readyNotice).font(.caption).workItemInsets()
            }
            if let head = detail.item.head, let base = detail.item.base {
                Label("\(head.label ?? head.ref ?? "?") into \(base.ref ?? "?")", systemImage: "arrow.triangle.merge")
                    .font(.footnote)
                    .workItemInsets()
            }
            NavigationLink(value: GitHubRoute.changes(server, repository, number)) {
                Label("Files Changed", systemImage: "plusminus")
                    .frame(minHeight: 44)
            }
            .accessibilityIdentifier("changes-row")
            .workItemInsets(top: 0, bottom: 0)
            NavigationLink(value: GitHubRoute.checks(server, repository, number)) {
                Label("Checks", systemImage: "checklist")
                    .frame(minHeight: 44)
            }
            .accessibilityIdentifier("checks-row")
            .workItemInsets(top: 0, bottom: 0)
            Button {
                let url = detail.item.htmlUrl ?? "https://github.com/\(repository.fullName)/pull/\(number)"
                start(server, EvClient.Repository(pullRequest: url), nil, [])
            } label: {
                Label("Start Session", systemImage: "play.circle")
                    .frame(minHeight: 44)
            }
            .accessibilityIdentifier("start-session")
            .workItemInsets(top: 0, bottom: 0)
        }
        .listRowBackground(Color.clear)
    }

    func target(_ purpose: String, commentId: Int? = nil) -> GitHub.DraftTarget {
        GitHub.DraftTarget(
            server: server, repository: repository, purpose: purpose, kind: kind, number: number, commentId: commentId
        )
    }

    /// What an edit begins from.
    private func base(for target: GitHub.DraftTarget) -> GitHub.Expect? {
        switch target.purpose {
        case "edit-item": GitHub.Expect(title: detail?.item.title, body: detail?.item.body ?? "")
        case "edit-comment": GitHub.Expect(body: detail?.comments.first { $0.id == target.commentId }?.body)
        default: nil
        }
    }
}

extension ItemPage {
    func load(afterWrite: Bool = false) async {
        if let discussion {
            await discussion.refresh(afterWrite: afterWrite)
            return
        }
        let read = shown.begin()
        let result: Result<GitHub.Detail, Error>
        do {
            var fresh = if let fetch {
                try await fetch()
            } else {
                try await client.githubDetail(repository, kind: kind, number: number)
            }
            guard fresh.item.number == number else {
                throw EvError(status: 0, code: "", message: "The server answered about another item")
            }
            if let body = fresh.item.body {
                await MarkdownText.prepare([body], gitHub: markdown(for: fresh.item))
                guard !Task.isCancelled else { return }
            }
            merges.observe(fresh.item)
            fresh.item = merges.shown(fresh.item)
            result = .success(fresh)
        } catch {
            result = .failure(error)
        }
        if shown.apply(read, result) {
            if detail == nil {
                description = GitHubDescription()
            } else {
                description.reconcileRoot(descriptionRoot, owner: descriptionOwner)
            }
        }
    }
}

private extension ItemPage {
    func markdown(for item: GitHub.Item) -> GitHubMarkdown {
        GitHubMarkdown(
            address: item.htmlUrl, repository: repository, kind: kind, number: number,
            previews: capabilities.contains(.mermaidPreviews) ? client : nil,
            imagePreviews: capabilities.contains(.imagePreviews) ? client : nil,
            imageViewer: detail?.previewGeneration
        )
    }

    var descriptionRoot: [GitHubMarkdownRow] {
        GitHubDescription.rootRows(detail?.item.body)
    }

    var descriptionOwner: GitHubDescription.Owner {
        GitHubDescription.Owner(
            client: client.cacheScope, repository: repository, kind: kind, number: number,
            page: detail.flatMap { markdown(for: $0.item).page }
        )
    }

    enum DiscussionAnchor: Hashable {
        case review(Int), thread(Int), comment(Int)
    }

    /// Every applied read changes its phase, if only by its time; a read
    /// merely started does not.
    struct DiscussionRead: Equatable {
        let owner: GitHubDescription.Owner
        let phase: GitHub.ReadFreshness
    }

    func discussionStart(_ detail: GitHub.Detail) -> DiscussionAnchor? {
        if let review = detail.reviews?.first {
            return .review(review.id)
        }
        if let thread = detail.threads?.first {
            return .thread(thread.id)
        }
        return detail.comments.first.map { .comment($0.id) }
    }

    func header(_ detail: GitHub.Detail) -> some View {
        VStack(alignment: .leading, spacing: Space.close) {
            Text(detail.item.title)
                .font(.detailTitle)
                .foregroundStyle(Theme.ink)
                .accessibilityAddTraits(.isHeader)
                .accessibilityIdentifier("github-item-title")
            ViewThatFits(in: .horizontal) {
                HStack(spacing: Space.close) { headerMetadata(detail) }
                    .fixedSize(horizontal: true, vertical: false)
                VStack(alignment: .leading, spacing: Space.tight) { headerMetadata(detail) }
            }
            if let labels = detail.item.labels, !labels.isEmpty {
                Text(labels.joined(separator: " · "))
                    .font(.footnote)
                    .foregroundStyle(Theme.inkDim)
                    .accessibilityLabel(Text("Labels, \(labels.joined(separator: ", "))"))
                    .accessibilityIdentifier("github-item-labels")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder func headerMetadata(_ detail: GitHub.Detail) -> some View {
        StateChip(state: detail.item.state)
        Text("by \(detail.item.author?.login ?? "someone")")
            .font(.footnote)
            .foregroundStyle(Theme.inkDim)
    }

    func descriptionRows(
        _ rows: [GitHubDescription.Row], owner: GitHubDescription.Owner, gitHub: GitHubMarkdown
    ) -> some View {
        ForEach(rows) { row in
            let prefix = row.id.count == 1 ? "github-description-block" : "github-description-child"
            descriptionBlock(row, owner: owner, gitHub: gitHub)
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier("\(prefix)-\(row.index)")
                .readingWidth()
                .workItemInsets(
                    top: descriptionGap(row),
                    bottom: row.id == rows.last?.id ? Space.block : 0
                )
                .listRowSeparator(.hidden)
        }
    }

    @ViewBuilder func descriptionBlock(
        _ row: GitHubDescription.Row, owner: GitHubDescription.Owner, gitHub: GitHubMarkdown
    ) -> some View {
        if let expanded = row.expanded, case let .disclosure(summary, _, _) = row.markdown.block {
            GitHubDisclosureButton(expanded: expanded) {
                description.toggle(row.id, owner: owner, expanded: expanded)
            } label: {
                GitHubDisclosureButton.title(summary)
            }
        } else {
            MarkdownText.row(row.markdown.block, gitHub: gitHub)
        }
    }

    func discussionCell(
        _ cell: GitHubDiscussion.Cell, owner: GitHubDescription.Owner, gitHub: GitHubMarkdown
    ) -> some View {
        // List can read IDs without constructing the row when every element
        // returns one concrete container. Keep the switch inside it.
        let row: GitHubDescription.Row? = if case let .block(body, index, _) = cell {
            conversation.block(body, at: index)
        } else {
            nil
        }
        return VStack(alignment: .leading, spacing: 0) {
            switch cell {
            case let .header(.comment(id), split):
                if let comment = conversation.comment(id) {
                    // an edit starts from the text shown: only a current one.
                    CommentRow(comment: comment, gitHub: gitHub, editable: displayed.isCurrent, headerOnly: split) {
                        writing = target("edit-comment", commentId: comment.id)
                    }
                    .readingWidth()
                }
            case let .header(.review(id), split):
                if let review = conversation.review(id) {
                    VStack(alignment: .leading, spacing: Space.close) {
                        DiscussionHeader(
                            author: review.author?.login, time: review.submittedAt, status: review.state?.lowercased()
                        )
                        if let commit = review.commitId, !commit.isEmpty {
                            reviewedCommit(commit, current: displayed.isCurrent ? detail?.headSha : nil)
                        }
                        if !split, let body = review.visibleBody, !body.isEmpty {
                            let source = GitHubImageSource(.review, id: review.id)
                            gitHub.photos(body, source: source, revision: review.previewRevision) {
                                MarkdownText(source: body, gitHub: gitHub)
                            }
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .readingWidth()
                }
            case .block:
                if let row {
                    discussionBlock(row, body: cell.body, owner: owner, gitHub: gitHub)
                }
            }
        }
        .workItemInsets(top: row.map(descriptionGap) ?? Space.item, bottom: row == nil ? Space.item : 0)
        .listRowSeparator(row == nil ? .visible : .hidden)
    }

    @ViewBuilder func discussionBlock(
        _ row: GitHubDescription.Row, body: GitHubDiscussion.Body,
        owner: GitHubDescription.Owner, gitHub: GitHubMarkdown
    ) -> some View {
        let (prefix, target): (String, GitHubImageSource) = switch body {
        case let .comment(id): ("comment-\(id)", .init(.comment, id: id))
        case let .review(id): ("review-\(id)", .init(.review, id: id))
        }
        let content = Group {
            if let expanded = row.expanded, case let .disclosure(summary, _, _) = row.markdown.block {
                GitHubDisclosureButton(expanded: expanded) {
                    conversation.toggle(row.id, body: body, page: owner)
                } label: {
                    GitHubDisclosureButton.title(summary)
                }
            } else {
                MarkdownText.row(row.markdown.block, gitHub: gitHub)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("\(prefix)-body-\(row.id.count)-\(row.index)")
        .readingWidth()
        // photos in a split row stay bound to the comment or review they
        // came from, like the whole body would be.
        if let source = conversation.source(of: body) {
            gitHub.photos(source.text, source: target, revision: source.revision) { content }
        } else {
            content
        }
    }

    func sectionTitle(_ title: String) -> some View {
        Text(title)
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(Theme.inkDim)
            .frame(maxWidth: .infinity, alignment: .leading)
            .readingWidth()
            .padding(.horizontal, Space.close)
            .accessibilityAddTraits(.isHeader)
    }

    func descriptionGap(_ row: GitHubDescription.Row) -> CGFloat {
        if row.index == 0 {
            return row.id.count == 1 ? 0 : Space.close
        }
        if row.id.count == 1, case .markdown(.heading) = row.markdown.block {
            return Space.card
        }
        return row.markdown.gap ?? Space.block
    }
}

extension GitHub.DraftTarget: @retroactive Identifiable {
    public var id: Self {
        self
    }
}
