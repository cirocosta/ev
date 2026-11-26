import EvKit
import SwiftUI

/// One ticket: its header, its description, and the tickets around it.
/// The parent and each child open the same page, so a story leads to its
/// epic and the epic to its other stories, like walking folders.
struct JiraIssuePage: View {
    let client: EvClient
    let key: String
    /// Where the ticket comes from: the machine, or a fixture.
    var fetch: ((String) async throws -> Jira.Issue)?
    @State private var issue: Jira.Issue?
    @State private var error: EvError?
    /// The description's blocks, parsed away from the main actor.
    @State private var blocks: [MarkdownBlock]?
    /// Its folded preview, prepared with the blocks.
    @State private var preview = Preview(blocks: [], truncated: false)
    /// The whole description is shown, not its first blocks.
    @State private var whole = false
    /// Which load is the latest: an older one that finishes after it
    /// changes nothing, so it cannot bring back a ticket a denial cleared.
    @State private var loads = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        List {
            if let error, issue != nil {
                JiraStaleWarning(error: error) { await load() }
            }
            if let issue {
                Section { header(issue.item) }
                    .listRowBackground(Color.clear)
                    .listRowInsets(EdgeInsets(top: 0, leading: Space.block, bottom: 0, trailing: Space.block))
                if let description = issue.description, !description.isEmpty {
                    Section("Description") { describe(description) }
                }
                if let parent = issue.item.parent {
                    Section("Parent") {
                        NavigationLink(value: JiraRoute.issue(client.endpoint.baseURL, parent.key)) {
                            HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                                JiraTypeIcon(kind: parent.type)
                                VStack(alignment: .leading, spacing: Space.tight) {
                                    Text(parent.summary).foregroundStyle(Theme.ink).lineLimit(2)
                                    Text(parent.key).font(.caption.monospaced()).foregroundStyle(Theme.inkDim)
                                }
                            }
                            .accessibilityElement(children: .combine)
                        }
                        .listRowBackground(Theme.raised)
                    }
                }
                if !issue.children.isEmpty {
                    Section {
                        ForEach(issue.children) { child in
                            NavigationLink(value: JiraRoute.issue(client.endpoint.baseURL, child.key)) {
                                JiraRow(item: child, showsStatus: true)
                            }
                            .listRowBackground(Theme.raised)
                        }
                    } header: {
                        HStack {
                            Text(Self.childrenTitle(issue.item.type))
                            Spacer()
                            Text(issue.childrenTruncated ? "\(issue.children.count)+" : "\(issue.children.count)")
                                .monospacedDigit()
                        }
                    }
                }
                details(issue)
            }
        }
        .scrollContentBackground(.hidden)
        .background { Theme.background.ignoresSafeArea() }
        .overlay { placeholder }
        .navigationTitle(key)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if let url = issue?.item.url {
                ToolbarItem(placement: .topBarTrailing) {
                    ShareLink(item: url) { Label("Share", systemImage: "square.and.arrow.up") }
                }
            }
        }
        .refreshable { await load() }
        .task {
            if issue == nil {
                await load()
            }
        }
    }

    private func header(_ item: Jira.Item) -> some View {
        VStack(alignment: .leading, spacing: Space.close) {
            HStack(spacing: Space.tight) {
                JiraTypeIcon(kind: item.type)
                Text("\(item.type.name) · \(item.key)")
                    .font(.subheadline)
                    .foregroundStyle(Theme.inkDim)
            }
            Text(item.summary)
                .font(.title2.weight(.bold))
                .foregroundStyle(Theme.ink)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: Space.close) {
                JiraStatusChip(status: item.status)
                if let priority = item.priority {
                    Text(priority).font(.caption).foregroundStyle(Theme.inkDim)
                }
            }
        }
        .padding(.vertical, Space.close)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// The description as rows of its blocks, so the list lays out only
    /// those in view. A long one shows its first blocks, within about a
    /// screenful, then a way to read the rest: the parent and children
    /// stay a short scroll away, and only what is shown is read aloud.
    @ViewBuilder private func describe(_: String) -> some View {
        if let blocks {
            let shown = whole ? blocks : preview.blocks
            ForEach(Array(shown.enumerated()), id: \.offset) { _, block in
                MarkdownText.row(block)
                    .listRowBackground(Theme.raised)
                    .listRowSeparator(.hidden)
            }
            // a preview that holds the whole description needs no button.
            if preview.truncated {
                Button(whole ? "Show Less" : "Show More") {
                    withAnimation(Motion.toggle(reduceMotion)) { whole.toggle() }
                }
                .font(.subheadline.weight(.semibold))
                .listRowBackground(Theme.raised)
                .listRowSeparator(.hidden)
            }
        } else {
            ProgressView().listRowBackground(Theme.raised)
        }
    }

    /// A description's folded preview, and whether it leaves anything out.
    struct Preview: Sendable {
        var blocks: [MarkdownBlock]
        var truncated: Bool
    }

    /// The first blocks of a description, within about a screenful of text,
    /// a first block larger than that cut to it; and whether anything,
    /// blocks or the cut block's rest, was left out.
    nonisolated static func preview(_ blocks: [MarkdownBlock], budget: Int = 600) -> Preview {
        var used = 0
        var kept: [MarkdownBlock] = []
        var cut = false
        for block in blocks {
            let size = block.textLength
            if !kept.isEmpty, used + size > budget {
                break
            }
            if size > budget {
                // one huge block would otherwise be built and read in full.
                kept.append(block.cut(to: budget))
                cut = true
            } else {
                kept.append(block)
            }
            used += size
        }
        return Preview(blocks: kept, truncated: cut || kept.count < blocks.count)
    }

    @ViewBuilder private func details(_ issue: Jira.Issue) -> some View {
        let rows: [(String, String)] = [
            ("Assignee", issue.assignee?.displayName), ("Reporter", issue.reporter?.displayName),
            ("Labels", issue.labels.isEmpty ? nil : issue.labels.joined(separator: ", ")),
            ("Created", issue.created?.formatted(date: .abbreviated, time: .omitted)),
            ("Updated", issue.item.updated?.formatted(.relative(presentation: .named))),
        ].compactMap { label, value in value.map { (label, $0) } }
        if !rows.isEmpty {
            Section("Details") {
                ForEach(rows, id: \.0) { label, value in
                    LabeledContent(label, value: value)
                        .listRowBackground(Theme.raised)
                }
            }
        }
    }

    @ViewBuilder private var placeholder: some View {
        if let error, issue == nil {
            ContentUnavailableView {
                Label(JiraMine.title(error), systemImage: "exclamationmark.triangle")
            } description: {
                Text(JiraMine.explanation(error)).errorDetail(ErrorText(error))
            } actions: {
                Button("Try Again") { Task { await load() } }
            }
        } else if issue == nil {
            ProgressView()
        }
    }

    private func load() async {
        loads += 1
        let mine = loads
        do {
            let fetched = if let fetch {
                try await fetch(key)
            } else {
                try await client.jiraIssue(key)
            }
            let source = fetched.description ?? ""
            let prepared = await Task.detached(priority: .userInitiated) { () -> ([MarkdownBlock], Preview) in
                let all = MarkdownBlock.cached(source)
                return (all, Self.preview(all))
            }.value
            guard mine == loads else { return }
            (blocks, preview) = prepared
            issue = fetched
            error = nil
        } catch {
            // a load given up on says nothing, and leaves the page as it was.
            guard mine == loads, ErrorText(error) != nil else { return }
            let error = error as? EvError ?? EvError(transport: error)
            self.error = error
            // a ticket that is gone, or a Jira that is denied, is not
            // shown as current, nor shared; a busy one keeps the last read.
            if Self.forgets(error) {
                issue = nil
                blocks = nil
                whole = false
            }
        }
    }

    /// The read ticket is no longer to be shown: Jira is denied, or the
    /// ticket is not there for the person any more.
    nonisolated static func forgets(_ error: EvError) -> Bool {
        Jira.denies(error) || error.status == 404
    }

    /// What an epic's children are called, and anything else's.
    static func childrenTitle(_ kind: Jira.Kind) -> String {
        if (kind.hierarchyLevel ?? 0) >= 1 || kind.name.lowercased() == "epic" {
            return "Work Items"
        }
        return "Subtasks"
    }
}

extension MarkdownBlock {
    /// The block with no more than about `limit` characters of text, its
    /// cut marked.
    func cut(to limit: Int) -> MarkdownBlock {
        func short(_ text: String) -> String {
            text.count > limit ? String(text.prefix(limit)) + "…" : text
        }
        switch self {
        case let .heading(level, text): return .heading(level, short(text))
        case let .paragraph(text): return .paragraph(short(text))
        case let .quote(text): return .quote(short(text))
        case let .code(language, text): return .code(language: language, text: short(text))
        case let .list(items):
            // the first item too: one huge bullet is cut, not kept whole.
            var used = 0
            var kept: [ListItem] = []
            for var item in items where used < limit {
                item.text = String(item.text.prefix(limit - used)) + (item.text.count > limit - used ? "…" : "")
                used += item.text.count
                kept.append(item)
            }
            return .list(kept)
        case let .table(header, rows, first, plan):
            var used = header.joined().count
            return .table(header: header.map(short), rows: rows.prefix { row in
                defer { used += row.joined().count }
                return used < limit
            }.map { $0.map(short) }, first: first, plan: plan)
        case .visual, .rule: return self
        }
    }

    /// About how much text the block shows, for a preview's budget.
    var textLength: Int {
        switch self {
        case let .heading(_, text), let .paragraph(text), let .quote(text): text.count
        case let .list(items): items.reduce(0) { $0 + $1.text.count }
        case let .code(_, text), let .visual(_, text, _): text.count
        case .rule: 1
        case let .table(header, rows, _, _): header.joined().count + rows.joined().joined().count
        }
    }
}
