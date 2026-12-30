import AssistantKit
import EvKit
import SwiftUI

enum Organizer: Identifiable {
    case labels(ConversationItem)
    case key
    case value(String, moving: ConversationItem?)
    case session(SessionLabel?)
    case quickSwitch

    var id: String {
        switch self {
        case .labels: "labels"
        case .key: "key"
        case .value: "value"
        case .session: "session"
        case .quickSwitch: "switch"
        }
    }
}

enum SidebarAction {
    case toggle(ConversationGroup)
    case organize(Organizer)
    case move(ConversationItem, ConversationGroup)
    case drag(MovePreview?)
    case edit(ProfileEdit)
}

struct SidebarNotice: Identifiable {
    let id = UUID()
    let message: String
    var undo: LabelTarget?
    var before: [SessionLabel] = []
}

/// Navigation and grouping are local. A server write names a single
/// conversation and never depends on which row has keyboard focus.
@Observable @MainActor
final class SidebarNavigation {
    let readings = ReadingPositions()
    var filter = SidebarFilter()
    var sheet: Organizer?
    // A new page can arrive before its sheet closes or after a long replay.
    // Never let a late focus request reach a different page.
    var composeOnPage: UUID?
    var drag: MovePreview?
    var notice: SidebarNotice?
    private(set) var recent: [ConversationID] = []
    private(set) var revealRequest = 0

    func reset() {
        readings.clear()
        filter = SidebarFilter()
        sheet = nil
        composeOnPage = nil
        drag = nil
        notice = nil
        recent = []
    }

    func group(by key: String) {
        filter.key = key
        filter.text = ""
    }

    func toggle(_ group: ConversationGroup) {
        guard filter.text.isEmpty else { return }
        if filter.collapsed.remove(group) == nil {
            filter.collapsed.insert(group)
        }
    }

    func show(_ group: ConversationGroup) {
        filter.collapsed.remove(group)
        filter.text = ""
        filter.archived = false
    }

    func reveal(_ item: ConversationItem) {
        show(item.group(by: filter.key))
        filter.archived = item.archived
        // Quick Switch can reopen the current chat while its row is hidden.
        revealRequest += 1
    }

    func visited(_ id: ConversationID) {
        recent.removeAll { $0 == id }
        recent.insert(id, at: 0)
        if recent.count > 20 {
            recent.removeLast()
        }
    }

    func back(in book: Notebook) {
        guard let item = book.catalog?[book.lastAssistant] else { return }
        reveal(item)
        book.navigate(to: item.id)
    }

    func start(in book: Notebook) async {
        let selected = book.selection
        let previous = book.page?.id
        await book.open()
        guard book.selection == selected, book.pending == nil, let page = book.page, page.id != previous else { return }
        composeOnPage = page.id
    }

    func move(_ item: ConversationItem, to group: ConversationGroup, in book: Notebook) {
        guard let labels = group.replacement(for: item) else { return }
        Task {
            do {
                let message = group.label == nil ? "Removed \(group.key) label" : "Moved to \(group.name)"
                try await save(labels, on: item, in: book, message: message)
            } catch {
                guard !book.suspended else { return }
                notice = SidebarNotice(message: error.localizedDescription)
            }
        }
    }

    func save(
        _ labels: [SessionLabel], on item: ConversationItem, in book: Notebook, message: String = "Labels updated",
    ) async throws {
        let result = try await book.setLabels(labels, for: item.target)
        if let new = book.catalog?[item.id] {
            filter.collapsed.remove(new.group(by: filter.key))
            if new.id == book.selection, !ConversationSearch(filter.text).matches(new) {
                filter.text = ""
            }
        }
        notice = SidebarNotice(message: message, undo: result, before: item.labels)
    }

    func undo(_ change: SidebarNotice, in book: Notebook) async {
        guard let target = change.undo, notice?.id == change.id else { return }
        do {
            _ = try await book.setLabels(change.before, for: target)
            if let restored = book.catalog?[target.id] {
                filter.collapsed.remove(restored.group(by: filter.key))
            }
            notice = nil
        } catch {
            guard !book.suspended else { return }
            notice = SidebarNotice(message: error.localizedDescription)
        }
    }
}

struct LabelNotice: View {
    let message: SidebarNotice
    let navigation: SidebarNavigation
    let book: Notebook

    var body: some View {
        HStack(spacing: 10) {
            Text(message.message).lineLimit(3).help(message.message)
            if message.undo != nil {
                Button("Undo") { Task { await navigation.undo(message, in: book) } }
                    .disabled(book.editingLabels)
            }
            Button("Dismiss", systemImage: "xmark") { navigation.notice = nil }
                .labelStyle(.iconOnly).buttonStyle(.plain).foregroundStyle(.secondary)
        }
        .font(.callout)
        .padding(.vertical, 8).padding(.horizontal, 12)
        .glassEffect(.regular, in: .rect(cornerRadius: 14))
        .padding(10)
        .task(id: message.id) {
            guard message.undo != nil else { return }
            try? await Task.sleep(for: .seconds(8))
            if !Task.isCancelled, navigation.notice?.id == message.id {
                navigation.notice = nil
            }
        }
    }
}
