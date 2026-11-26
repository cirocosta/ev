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
    var defaultBranch: String?
    var start: ((URL, EvClient.Repository, String?, [EvClient.GitHubIssueInput]) -> Void)?
    /// Reads a page in place of the server: the gallery's fixtures.
    var read: ((GitHub.ListTicket) async -> Result<GitHub.Page, Error>?)?
    @State private var list = GitHub.ListModel()
    @State private var state = "open"
    @State private var visible = VisibleRows()
    @State private var selecting = false
    @State private var picked: Set<EvClient.GitHubIssueInput> = []
    @State private var preparing = false
    @State private var selectionError: String?

    var body: some View {
        ScrollViewReader { proxy in
            List {
                if let selectionError {
                    Text(selectionError).font(.footnote).foregroundStyle(Theme.failed)
                        .listRowBackground(Color.clear)
                }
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
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
            .background { Theme.background.ignoresSafeArea() }
            .overlay { placeholder }
            .navigationTitle(kind == .issue ? "Issues" : "Pull Requests")
            .navigationSubtitle(repository.fullName)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    if selecting {
                        Button("Done") { endSelection() }.disabled(preparing)
                    } else {
                        Picker("State", selection: $state) {
                            Text("Open").tag("open")
                            Text("Closed").tag("closed")
                            Text("All").tag("all")
                        }
                        .pickerStyle(.menu)
                        .accessibilityIdentifier("state-filter")
                    }
                }
                if kind == .issue, start != nil, !list.rows.isEmpty || selecting {
                    ToolbarItem(placement: .bottomBar) {
                        if selecting {
                            Button(
                                preparing ? "Preparing…" : picked
                                    .isEmpty ? "Plan Selected Issues" :
                                    "Plan \(picked.count) \(picked.count == 1 ? "Issue" : "Issues")",
                                systemImage: "checklist"
                            ) {
                                preparing = true
                            }
                            .disabled(picked.isEmpty || preparing)
                            .accessibilityIdentifier("plan-selected-issues")
                        } else {
                            Button("Select Issues", systemImage: "checkmark.circle") { selecting = true }
                                .accessibilityIdentifier("select-github-issues")
                        }
                    }
                }
            }
            .refreshable { list.refresh() }
            .task(id: query) {
                let displayed = query
                guard list.show(displayed) == nil, read == nil,
                      await client.shouldRefreshGitHubOpen(displayed),
                      !Task.isCancelled, list.query == displayed
                else { return }
                list.refresh(keepingTail: true)
            }
            .task(id: preparing) {
                if preparing {
                    await startPicked()
                }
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
            .onChange(of: list.phase) { _, phase in
                if case .failed = phase, list.rows.isEmpty {
                    endSelection()
                }
            }
            .onChange(of: list.rows.map(\.number)) { _, numbers in
                let listed = Set(numbers)
                picked = picked.filter { listed.contains($0.number) }
            }
        }
    }

    private var rows: some View {
        ForEach(list.rows) { item in
            row(item)
                .accessibilityIdentifier("item-\(item.number)")
                .navigationLinkIndicatorVisibility(.hidden)
                .listRowBackground(Color.clear)
                .listRowInsets(EdgeInsets(top: 8, leading: Space.card, bottom: 8, trailing: Space.card))
                .listRowSeparator(.hidden, edges: .top)
                .listRowSeparatorTint(Theme.border, edges: .bottom)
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
    private func row(_ item: GitHub.Item) -> some View {
        if selecting {
            let input = EvClient.GitHubIssueInput(number: item.number, address: item.htmlUrl, repository: repository)
            let checked = input.map { picked.contains($0) } ?? false
            Button {
                guard let input else { return }
                if !picked.insert(input).inserted {
                    picked.remove(input)
                }
            } label: {
                HStack(spacing: Space.close) {
                    Image(systemName: checked ? "checkmark.circle.fill" : "circle")
                        .foregroundStyle(checked ? Color.accentColor : Theme.inkDim)
                        .accessibilityHidden(true)
                    ItemRow(item: item, showsState: item.state != state)
                    Spacer(minLength: 0)
                }
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .disabled(input == nil || preparing)
            .accessibilityAddTraits(checked ? .isSelected : [])
        } else {
            NavigationLink(value: GitHubRoute.item(server, repository, kind, item.number)) {
                ItemRow(item: item, showsState: item.state != state)
            }
        }
    }

    private func endSelection() {
        selecting = false
        picked = []
        selectionError = nil
    }

    private func startPicked() async {
        defer { preparing = false }
        guard let start, !picked.isEmpty else { return }
        let chosen = picked.sorted { $0.number < $1.number }
        let first = chosen[0]
        selectionError = nil
        do {
            let branch: String? = if let defaultBranch {
                defaultBranch
            } else {
                try await client.githubRepository(repository).viewer?.defaultBranch
            }
            guard !Task.isCancelled, picked == Set(chosen) else { return }
            guard let branch, !branch.isEmpty else {
                selectionError = "GitHub did not provide the repository’s default branch."
                return
            }
            let checkout = EvClient.Repository(url: first.repositoryURL.absoluteString, branch: branch)
            let links = chosen.map { "- \($0.url.absoluteString)" }.joined(separator: "\n")
            let prompt = "/plan\nPlan how to address the selected issues:\n\n\(links)"
            endSelection()
            start(server, checkout, prompt, chosen)
        } catch {
            guard !Task.isCancelled else { return }
            selectionError = ErrorText(error)?.summary ?? error.localizedDescription
        }
    }

    @ViewBuilder
    private var placeholder: some View {
        switch list.phase {
        case .loading where list.rows.isEmpty:
            ProgressView(kind == .issue ? "Loading issues…" : "Loading pull requests…")
                .foregroundStyle(Theme.inkDim)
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
        if ticket.cursor == 1, read == nil, let saved = await client.savedGitHubOpen(ticket.query) {
            list.seed(saved, for: ticket)
        }
        let answer = if let read {
            await read(ticket)
        } else {
            await client.githubList(for: ticket)
        }
        if let answer {
            list.apply(ticket, answer, visible: visible.ids)
        }
    }

    private var query: GitHub.ListQuery {
        GitHub.ListQuery(server: server, repository: repository, kind: kind, state: state, warm: warm)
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
    let showsState: Bool
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(item.title)
                .font(.body.weight(.medium))
                .lineLimit(typeSize.isAccessibilitySize ? nil : 2)
            let layout = typeSize.isAccessibilitySize
                ? AnyLayout(VStackLayout(alignment: .leading, spacing: 4))
                : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 8))
            layout {
                Text("#\(String(item.number)) · \(item.author?.login ?? "someone")\(comments)")
                    .font(.footnote)
                    .foregroundStyle(Theme.inkDim)
                if showsState {
                    StateChip(state: item.state)
                }
            }
        }
        .padding(.vertical, 2)
    }

    private var comments: String {
        guard let n = item.comments, n > 0 else { return "" }
        return " · \(n) comment\(n == 1 ? "" : "s")"
    }
}
