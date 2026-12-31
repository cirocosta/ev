import AssistantKit
import SwiftUI

struct SwitchMatches: Sendable {
    struct Query: Equatable, Sendable {
        let catalog: Catalog
        var text = ""
        var archived = false

        static func == (lhs: Self, rhs: Self) -> Bool {
            lhs.catalog === rhs.catalog && lhs.archived == rhs.archived && lhs.text.utf8.elementsEqual(rhs.text.utf8)
        }
    }

    let query: Query
    let items: [ConversationItem]
    let more: Bool

    /// Keep only the best page. An exact title still wins at the end
    /// of a large history. When browsing, show the previous chat first.
    @concurrent static func find(_ query: Query, recent: [ConversationID]) async throws -> Self {
        let match = ConversationSearch(query.text)
        let limit = 80
        var exact: [ConversationItem] = []
        var other: [ConversationItem] = []
        var count = 0
        func include(_ item: ConversationItem) {
            guard match.matches(item) else { return }
            count += 1
            if !match.empty, item.name.localizedStandardCompare(query.text) == .orderedSame {
                if exact.count < limit {
                    exact.append(item)
                }
            } else if other.count < limit {
                other.append(item)
            }
        }
        let ordered = match.empty ? Array(recent.dropFirst()) + recent.prefix(1) : recent
        for id in ordered {
            if let item = query.catalog[id], item.archived == query.archived {
                include(item)
            }
        }
        let seen = Set(ordered)
        for (i, item) in query.catalog.items(archived: query.archived).enumerated() {
            if i.isMultiple(of: 128) {
                try Task.checkCancellation()
            }
            if match.empty, count > limit {
                break
            }
            if !seen.contains(item.id) {
                include(item)
            }
        }
        return Self(query: query, items: Array((exact + other).prefix(limit)), more: count > limit)
    }
}

struct QuickSwitch: View {
    let book: Notebook
    let navigation: SidebarNavigation
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var archived = false
    @State private var selected: ConversationID?
    @State private var matches: SwitchMatches?
    @State private var submitted: SwitchMatches.Query?
    @FocusState private var focused: Bool

    private var query: SwitchMatches.Query? {
        book.catalog.map { .init(catalog: $0, text: text, archived: archived) }
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 9) {
                Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                TextField("Search by name or key=value", text: $text)
                    .textFieldStyle(.plain).font(.title3).focused($focused)
                    .onSubmit {
                        if matches?.query == query {
                            open(selected)
                        } else {
                            submitted = query
                        }
                    }
                    .onKeyPress(.upArrow) { step(-1) }
                    .onKeyPress(.downArrow) { step(1) }
                Button("esc") { dismiss() }.controlSize(.small).keyboardShortcut(.cancelAction)
                    .accessibilityLabel("Close")
            }.padding(15)
            Divider()
            results
            Divider()
            HStack(spacing: 9) {
                Label("Navigate", systemImage: "arrow.up.arrow.down")
                Label("Open", systemImage: "return")
                Spacer()
                Button(
                    archived ? "Back to Active" : "Archived",
                    systemImage: archived ? "chevron.left" : "archivebox",
                ) {
                    archived.toggle()
                    focused = true
                }.buttonStyle(.plain)
            }.font(.caption).foregroundStyle(.secondary).padding(11)
        }
        .frame(width: 492, height: 430)
        .onAppear { focused = true }
        .onChange(of: query) {
            if submitted != query {
                submitted = nil
            }
        }
        .task(id: query) { await refresh() }
    }

    @ViewBuilder private var results: some View {
        if let matches, !matches.items.isEmpty {
            ScrollViewReader { reader in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 1) {
                        Text(matches.more ? "Top matches · Type to narrow the list" :
                            matches.query.archived ? "Archived sessions" : "Conversations")
                            .font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                            .padding(.leading, 10).padding(.vertical, 4)
                        ForEach(matches.items) { item in
                            row(item).id(item.id)
                        }
                    }.padding(7)
                }
                .onChange(of: selected) {
                    if let selected {
                        reader.scrollTo(selected)
                    }
                }
            }
        } else {
            Text(matches == nil ? "Searching…" : "No matches").foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func row(_ item: ConversationItem) -> some View {
        let highlighted = selected == item.id
        let group = item.group(by: navigation.filter.key)
        let kind = item.id.isSession ? "Session" : "Assistant"
        let detail = item.id.isSession && item.detail != group.name ? item.detail : kind
        return Button { open(item.id) } label: {
            HStack(spacing: 10) {
                Image(systemName: item.symbol).frame(width: 18)
                VStack(alignment: .leading, spacing: 1) {
                    Text(item.name)
                    Text(group.name + " · " + detail)
                        .font(.caption).opacity(highlighted ? 0.9 : 0.65)
                }
                Spacer(minLength: 5)
                if item.id == book.selection {
                    Image(systemName: "checkmark").accessibilityLabel("Current")
                }
                if let status = item.activity, !item.archived {
                    Text(status).font(.callout)
                        .foregroundStyle(highlighted ? .white : item.needsReply ? Color.orange : .accentColor)
                }
                Text(item.age()).font(.caption.monospacedDigit()).opacity(0.76)
            }
            .padding(.horizontal, 11).frame(height: 41).lineLimit(1)
            .foregroundStyle(highlighted ? Color.white : .primary)
            .background(highlighted ? Color.accentColor : .clear, in: .rect(cornerRadius: 9))
            .contentShape(Rectangle())
        }.buttonStyle(.plain).accessibilityAddTraits(highlighted ? .isSelected : [])
    }

    private func step(_ amount: Int) -> KeyPress.Result {
        guard let matches, matches.query == query, !matches.items.isEmpty else { return .handled }
        let index = matches.items.firstIndex { $0.id == selected } ?? 0
        selected = matches.items[max(0, min(matches.items.count - 1, index + amount))].id
        return .handled
    }

    private func refresh() async {
        guard let query, let next = try? await SwitchMatches.find(query, recent: navigation.recent),
              !Task.isCancelled, query == self.query else { return }
        if matches?.query.text != query.text || matches?.query.archived != query.archived ||
            !next.items.contains(where: { $0.id == selected })
        {
            selected = next.items.first?.id
        }
        matches = next
        if submitted == query {
            submitted = nil
            open(selected)
        }
    }

    private func open(_ id: ConversationID?) {
        guard let id, matches?.query == query, let item = book.catalog?[id] else { return }
        navigation.reveal(item)
        book.navigate(to: id)
        navigation.composeOnPage = book.requestedPage?.id
        dismiss()
    }
}
