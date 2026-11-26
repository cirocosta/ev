import EvKit
import SwiftUI

/// Pages of issues or pull requests, a page at a time. A warm list of
/// open pull requests shows the server's saved first page at once and
/// says when it was last checked.
struct ItemListPage: View {
    let client: EvClient
    let server: URL
    let repository: GitHub.Repository
    let kind: GitHub.Kind
    /// Whether the server serves open pull requests warm.
    var warm = false
    /// Reads a page in place of the server: the gallery's fixtures.
    var read: ((GitHub.ListTicket) async -> Result<GitHub.Page, Error>?)?
    @State private var list = GitHub.ListModel()
    @State private var state = "open"
    @State private var visible = VisibleRows()

    var body: some View {
        ScrollViewReader { proxy in
            List {
                if let freshness = list.freshness {
                    // a header, not a row: the rows' card keeps its corners.
                    Section {
                        rows
                    } header: {
                        WarmFreshness(freshness: freshness, checking: list.revalidating).textCase(nil)
                    }
                } else {
                    rows
                }
                if let error = list.pageError {
                    Button {
                        list.more()
                    } label: {
                        Label("\(error.summary) Tap to try again.", systemImage: "arrow.clockwise")
                            .font(.footnote)
                            .foregroundStyle(Theme.failed)
                    }
                    .errorDetail(error)
                    .listRowBackground(Color.clear)
                } else if list.offersMore {
                    Button {
                        list.more(atEnd: true)
                    } label: {
                        Label("Load More", systemImage: "arrow.down.circle")
                            .font(.footnote.weight(.medium))
                            .foregroundStyle(Theme.ink)
                            .frame(maxWidth: .infinity)
                    }
                    .accessibilityIdentifier("load-more")
                    .listRowBackground(Color.clear)
                } else if list.inFlight != nil, !list.rows.isEmpty, !list.revalidating {
                    ProgressView().frame(maxWidth: .infinity).listRowBackground(Color.clear)
                }
            }
            .scrollContentBackground(.hidden)
            .background { Theme.background.ignoresSafeArea() }
            .overlay { placeholder }
            .navigationTitle(kind == .issue ? "Issues" : "Pull Requests")
            .navigationSubtitle(repository.fullName)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Picker("State", selection: $state) {
                        Text("Open").tag("open")
                        Text("Closed").tag("closed")
                        Text("All").tag("all")
                    }
                    .pickerStyle(.menu)
                    .accessibilityIdentifier("state-filter")
                }
            }
            .refreshable { list.refresh() }
            .task(id: state) {
                let query = GitHub.ListQuery(
                    server: server,
                    repository: repository,
                    kind: kind,
                    state: state,
                    warm: warm
                )
                // back from a pull request, the list on screen stays.
                list.show(query)
            }
            // the read in flight lives with the view: leaving the list
            // or its filter cancels it, a paced retry included.
            .task(id: list.inFlight) { await load() }
            .onChange(of: list.wantsMore) { _, wants in
                if wants {
                    list.more()
                }
            }
            .onChange(of: list.anchor) { _, anchor in
                // a changed first page: keep the row read in place.
                if let anchor {
                    proxy.scrollTo(anchor.id, anchor: .top)
                }
            }
        }
    }

    private var rows: some View {
        ForEach(list.rows) { item in
            NavigationLink(value: GitHubRoute.item(server, repository, kind, item.number)) {
                ItemRow(item: item)
            }
            .accessibilityIdentifier("item-\(item.number)")
            .listRowBackground(Theme.raised)
            .onAppear {
                visible.ids.insert(item.id)
                if item.id == list.rows.last?.id {
                    list.reachedEnd()
                }
            }
            .onDisappear { visible.ids.remove(item.id) }
        }
    }

    @ViewBuilder
    private var placeholder: some View {
        switch list.phase {
        case .loading where list.rows.isEmpty:
            ProgressView()
        case .empty:
            ContentUnavailableView(
                kind == .issue ? "No Issues" : "No Pull Requests", systemImage: "tray",
                description: Text("Nothing \(state == "all" ? "" : state + " ")in \(repository.fullName).")
            )
        case let .failed(message):
            ContentUnavailableView {
                Label("Could Not Load", systemImage: "exclamationmark.triangle")
            } description: {
                Text(message.summary).errorDetail(message)
            } actions: {
                Button("Try Again") { list.refresh() }
            }
        default:
            EmptyView()
        }
    }

    /// Reads the page in flight; its answer is applied only if it is
    /// still the one the list waits for. A view that comes back reads
    /// it again.
    private func load() async {
        guard let ticket = list.inFlight else { return }
        let answer = if let read {
            await read(ticket)
        } else {
            await client.githubList(for: ticket)
        }
        if let answer {
            list.apply(ticket, answer, visible: visible.ids)
        }
    }
}

/// The rows on screen, out of observation: scrolling redraws nothing.
@MainActor
private final class VisibleRows {
    var ids: Set<Int> = []
}

/// When a warm list's first page was last checked with GitHub.
struct WarmFreshness: View {
    let freshness: GitHub.Freshness
    /// This list's own check of the first page is in flight.
    var checking = false

    var body: some View {
        TimelineView(.everyMinute) { context in
            Label(Self.caption(freshness, checking: checking, now: context.date), systemImage: symbol)
                .font(.footnote)
                .foregroundStyle(freshness.stale && !checking ? Theme.waiting : Theme.inkDim)
        }
        .accessibilityIdentifier("warm-freshness")
    }

    private var symbol: String {
        if freshness.checking || checking {
            return "arrow.triangle.2.circlepath"
        }
        return freshness.stale ? "exclamationmark.triangle" : "checkmark.circle"
    }

    nonisolated static func caption(_ freshness: GitHub.Freshness, checking: Bool, now: Date) -> String {
        // a server clock ahead of this one is not news from the future.
        let words = RelativeDateTimeFormatter()
        words.dateTimeStyle = .named
        let ago = freshness.fetchedAt.map { at in
            // "now" alone reads as a verb: "Checked now".
            now.timeIntervalSince(at) < 60 ? "just now" : words.localizedString(for: at, relativeTo: now)
        }
        switch (freshness.checking || checking, ago) {
        case (true, nil): return "Loading from GitHub"
        case let (true, ago?): return "Checking GitHub, last checked \(ago)"
        case (false, nil): return freshness.stale ? "Could not check GitHub" : "Not checked with GitHub yet"
        case let (false, ago?): return freshness.stale ? "May be out of date, checked \(ago)" : "Checked \(ago)"
        }
    }
}

struct ItemRow: View {
    let item: GitHub.Item

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline) {
                Text(item.title).font(.body.weight(.medium)).lineLimit(2)
                Spacer(minLength: 8)
                StateChip(state: item.state)
            }
            Text("#\(String(item.number)) · \(item.author?.login ?? "someone")\(comments)")
                .font(.footnote)
                .foregroundStyle(Theme.inkDim)
        }
        .padding(.vertical, 2)
    }

    private var comments: String {
        guard let n = item.comments, n > 0 else { return "" }
        return " · \(n) comment\(n == 1 ? "" : "s")"
    }
}

/// An issue or pull request: its description and discussion, and what
/// the server's account may do with it.
struct ItemPage: View {
    let client: EvClient
    let server: URL
    let repository: GitHub.Repository
    let kind: GitHub.Kind
    let number: Int
    let start: (URL, EvClient.Repository, String?) -> Void
    /// Where the detail comes from: the server, or a fixture.
    var fetch: (() async throws -> GitHub.Detail)?
    /// The last good read and how current it is; a late answer of an
    /// earlier read is fenced off. Given only by a fixture.
    @State var shown = GitHub.Retained<GitHub.Detail>()
    @State private var writing: GitHub.DraftTarget?
    @State private var merges = GitHub.MergeEvidence()

    private var detail: GitHub.Detail? {
        shown.value
    }

    var body: some View {
        List {
            if case let .stale(checked, reason) = shown.phase {
                GitHubStaleStatus(checked: checked, reason: reason) { await load() }
            }
            if let detail {
                header(detail)
                if kind == .pull {
                    pullSection(detail)
                }
                if let body = detail.item.body, !body.isEmpty {
                    Section {
                        MarkdownText(source: body)
                    }
                    .listRowBackground(Theme.raised)
                }
                if let reviews = detail.reviews, !reviews.isEmpty {
                    Section("Reviews") {
                        ForEach(reviews) { review in
                            VStack(alignment: .leading, spacing: 4) {
                                Text("\(review.author?.login ?? "someone") · \(review.state?.lowercased() ?? "")")
                                    .font(.footnote.weight(.semibold))
                                if let body = review.body, !body.isEmpty {
                                    MarkdownText(source: body)
                                }
                            }
                        }
                    }
                    .listRowBackground(Theme.raised)
                }
                if let threads = detail.threads, !threads.isEmpty {
                    Section("Review threads") {
                        ForEach(threads) { thread in
                            ThreadRow(thread: thread) {
                                writing = target("reply", commentId: thread.id)
                            }
                        }
                    }
                    .listRowBackground(Theme.raised)
                }
                Section(detail.comments.isEmpty ? "No comments yet" : "Conversation") {
                    ForEach(detail.comments) { comment in
                        // an edit starts from the text shown: only a current one.
                        CommentRow(comment: comment, editable: shown.isCurrent) {
                            writing = target("edit-comment", commentId: comment.id)
                        }
                    }
                    if !detail.complete {
                        Text("Older comments were not all read.").font(.footnote).foregroundStyle(Theme.inkDim)
                    }
                }
                .listRowBackground(Theme.raised)
            } else if case let .gone(reason) = shown.phase {
                GitHubGone(reason: reason) { await load() }
            } else if case let .failed(error) = shown.phase {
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
        .scrollContentBackground(.hidden)
        .background { Theme.background.ignoresSafeArea() }
        .overlay {
            if shown.phase == .loading {
                ProgressView()
            }
        }
        .onChange(of: shown.phase) { old, new in GitHub.ReadFreshness.announce(from: old, to: new) }
        .navigationTitle("#\(String(number))")
        .navigationSubtitle(repository.fullName)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar { toolbar }
        .refreshable { await load() }
        .task { await load() }
        .sheet(item: $writing) { target in
            WriteSheet(client: client, repository: repository, target: target, base: base(for: target)) { _ in
                Task { await load() }
            }
        }
    }

    @ToolbarContentBuilder
    private var toolbar: some ToolbarContent {
        if let detail {
            ToolbarItem(placement: .bottomBar) {
                if detail.item.actions?.comment ?? true {
                    Button("Comment", systemImage: "text.bubble") { writing = target("comment") }
                        .accessibilityIdentifier("comment-button")
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                // edits and state changes follow from the item as read: a
                // read that is not current offers none of them.
                let current = shown.isCurrent
                Menu("Actions", systemImage: "ellipsis.circle") {
                    if current, kind == .issue, let issue = issueLink(detail) {
                        Button("Plan a fix", systemImage: "checklist") {
                            start(server, issue.repository, "/plan\nPlan how to address \(issue.url.absoluteString).")
                        }
                        .accessibilityIdentifier("plan-issue-fix")
                    }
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

    private func issueLink(_ detail: GitHub.Detail) -> (url: URL, repository: EvClient.Repository)? {
        guard let address = detail.item.htmlUrl, let url = URL(string: address), url.scheme == "https",
              url.lastPathComponent == String(number), url.deletingLastPathComponent().lastPathComponent == "issues"
        else { return nil }
        let root = url.deletingLastPathComponent().deletingLastPathComponent()
        let slug = root.pathComponents.suffix(2).joined(separator: "/")
        guard slug.caseInsensitiveCompare(detail.repository) == .orderedSame,
              var repository = URLComponents(url: root, resolvingAgainstBaseURL: false), repository.host != nil,
              repository.user == nil, repository.password == nil
        else { return nil }
        repository.query = nil
        repository.fragment = nil
        guard let clone = repository.url else { return nil }
        return (url, EvClient.Repository(url: clone.absoluteString, branch: detail.viewer.defaultBranch ?? ""))
    }

    private func header(_ detail: GitHub.Detail) -> some View {
        Section {
            VStack(alignment: .leading, spacing: 8) {
                Text(detail.item.title).font(.title3.weight(.semibold))
                HStack(spacing: 8) {
                    StateChip(state: detail.item.state)
                    Text("#\(String(detail.item.number)) by \(detail.item.author?.login ?? "someone")")
                        .font(.footnote)
                        .foregroundStyle(Theme.inkDim)
                }
            }
        }
        .listRowBackground(Color.clear)
    }

    private func pullSection(_ detail: GitHub.Detail) -> some View {
        Section {
            if let head = detail.item.head, let base = detail.item.base {
                Label("\(head.label ?? head.ref ?? "?") into \(base.ref ?? "?")", systemImage: "arrow.triangle.merge")
                    .font(.footnote)
            }
            NavigationLink(value: GitHubRoute.changes(server, repository, number)) {
                Label("Files Changed", systemImage: "plusminus")
            }
            .accessibilityIdentifier("changes-row")
            NavigationLink(value: GitHubRoute.checks(server, repository, number)) {
                Label("Checks", systemImage: "checklist")
            }
            .accessibilityIdentifier("checks-row")
            Button("Start Session", systemImage: "play.circle") {
                let url = detail.item.htmlUrl ?? "https://github.com/\(repository.fullName)/pull/\(number)"
                start(server, EvClient.Repository(pullRequest: url), nil)
            }
            .accessibilityIdentifier("start-session")
        }
        .listRowBackground(Theme.raised)
    }

    private func target(_ purpose: String, commentId: Int? = nil) -> GitHub.DraftTarget {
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

    private func load() async {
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
            merges.observe(fresh.item)
            fresh.item = merges.shown(fresh.item)
            result = .success(fresh)
        } catch {
            result = .failure(error)
        }
        shown.apply(read, result)
    }
}

extension GitHub.DraftTarget: @retroactive Identifiable {
    public var id: Self {
        self
    }
}

struct CommentRow: View {
    let comment: GitHub.Comment
    var editable = true
    let edit: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(comment.author?.login ?? "someone").font(.footnote.weight(.semibold))
                Spacer()
                if editable, comment.editable == true {
                    Button("Edit", action: edit).font(.footnote).buttonStyle(.borderless)
                }
            }
            MarkdownText(source: comment.body)
        }
        .padding(.vertical, 2)
        .accessibilityIdentifier("comment-\(comment.id)")
    }
}

struct ThreadRow: View {
    let thread: GitHub.Thread
    let reply: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Text(anchor).font(.caption.monospaced()).foregroundStyle(Theme.inkDim)
                if thread.outdated {
                    Text("Outdated").font(.caption2.weight(.semibold)).foregroundStyle(Theme.waiting)
                }
                if thread.resolved == true {
                    Text("Resolved").font(.caption2.weight(.semibold)).foregroundStyle(Theme.running)
                }
                Spacer()
                Button("Reply", action: reply).font(.footnote).buttonStyle(.borderless)
            }
            ForEach(thread.comments) { comment in
                VStack(alignment: .leading, spacing: 2) {
                    Text(comment.author?.login ?? "someone").font(.caption.weight(.semibold))
                    MarkdownText(source: comment.body)
                }
            }
        }
        .padding(.vertical, 2)
    }

    /// The file and line; an outdated anchor shows the line it had.
    private var anchor: String {
        let line = thread.line ?? thread.originalLine
        return [thread.path, line.map { "line \($0)" }].compactMap(\.self).joined(separator: " · ")
    }
}
