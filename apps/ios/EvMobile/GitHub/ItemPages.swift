import EvKit
import SwiftUI

/// Pages of issues or pull requests, a page at a time.
struct ItemListPage: View {
    let client: EvClient
    let server: URL
    let repository: GitHub.Repository
    let kind: GitHub.Kind
    @State private var list = GitHub.ListModel()
    @State private var state = "open"

    var body: some View {
        List {
            ForEach(list.rows) { item in
                NavigationLink(value: GitHubRoute.item(server, repository, kind, item.number)) {
                    ItemRow(item: item)
                }
                .accessibilityIdentifier("item-\(item.number)")
                .listRowBackground(Theme.raised)
                .onAppear {
                    if item.id == list.rows.last?.id {
                        load(list.more())
                    }
                }
            }
            if let error = list.pageError {
                Button {
                    load(list.more())
                } label: {
                    Label("\(error). Tap to try again.", systemImage: "arrow.clockwise")
                        .font(.footnote)
                        .foregroundStyle(Theme.failed)
                }
                .listRowBackground(Color.clear)
            } else if list.inFlight != nil, !list.rows.isEmpty {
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
        .refreshable { load(list.refresh()) }
        .task(id: state) {
            load(list.open(GitHub.ListQuery(server: server, repository: repository, kind: kind, state: state)))
        }
        .onChange(of: list.wantsMore) { _, wants in
            if wants {
                load(list.more())
            }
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
                Text(message)
            } actions: {
                Button("Try Again") { load(list.refresh()) }
            }
        default:
            EmptyView()
        }
    }

    /// Reads a page; its answer is applied only if it is still the one
    /// the list waits for.
    private func load(_ ticket: GitHub.ListTicket?) {
        guard let ticket else { return }
        Task {
            let result: Result<GitHub.Page, Error>
            do {
                result = try await .success(client.githubList(
                    ticket.query.repository, kind: ticket.query.kind, state: ticket.query.state, page: ticket.cursor
                ))
            } catch {
                result = .failure(error)
            }
            list.apply(ticket, result)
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
    let start: (URL, String) -> Void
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
                    Text(error)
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
                start(server, detail.item.htmlUrl ?? "https://github.com/\(repository.fullName)/pull/\(number)")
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
