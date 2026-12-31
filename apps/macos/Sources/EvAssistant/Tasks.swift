import AssistantKit
import EvKit
import SwiftUI

struct TaskPanel: View {
    let book: Notebook
    @Binding var presented: Bool

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("Tasks").font(.headline)
                Spacer()
                Button("Close", systemImage: "xmark") { presented = false }
                    .labelStyle(.iconOnly).buttonStyle(.plain)
            }.padding(16)
            Divider()
            if let page = book.page, let tasks = page.tasks {
                ChapterTasks(book: book, page: page, tasks: tasks).id(page.id)
            } else {
                ContentUnavailableView("No conversation", systemImage: "checklist")
            }
        }
    }
}

private enum Filter: String, CaseIterable {
    case all = "All"
    case active = "Active"
    case finished = "Finished"

    func includes(done: Bool) -> Bool {
        self == .all || (self == .finished) == done
    }
}

private struct ChapterTasks: View {
    let book: Notebook
    let page: Page
    let tasks: Page.Tasks
    @State private var filter = Filter.all
    @State private var search = ""
    @State private var searching = false
    @FocusState private var searchFocused: Bool
    @State private var visible: Set<String> = []
    @State private var statuses: [String: LinkedWorkerStatus] = [:]
    @State private var selected: LinkedChild?
    @Environment(\.scenePhase) private var scene

    private var children: [LinkedChild] {
        tasks.children.reversed().filter {
            filter.includes(done: $0.finished) && (matches($0.task) || matches(tasks.reports[$0.id] ?? ""))
        }
    }

    private func requests(for workers: [LinkedChild]) -> [LinkedStatusRequest] {
        guard page.connected, scene == .active else { return [] }
        let ids = workers.compactMap { $0.local && !$0.finished && visible.contains($0.id) ? $0.id : nil }
        return stride(from: 0, to: ids.count, by: 20).compactMap { i in
            LinkedStatusRequest(
                parent: page.target.session, incarnation: page.target.incarnation,
                lineage: tasks.lineage, children: Array(ids[i...].prefix(20)),
            )
        }
    }

    private func matches(_ text: String) -> Bool {
        search.isEmpty || text.localizedStandardContains(search)
    }

    var body: some View {
        let goal = tasks.goal.flatMap { goal in
            matches(goal.objective) && filter.includes(done: goal.status == .done) ? goal : nil
        }
        let steps = tasks.checklist?.steps.enumerated().filter { _, step in
            matches(step.text) && filter.includes(done: step.status == .done)
        } ?? []
        let workers = children
        let active = requests(for: workers)
        VStack(spacing: 10) {
            HStack {
                Picker("Filter", selection: $filter) {
                    ForEach(Filter.allCases, id: \.self) { Text($0.rawValue) }
                }
                .labelsHidden().pickerStyle(.segmented)
                Button("Search", systemImage: "magnifyingglass") {
                    if searching {
                        clearSearch()
                    } else {
                        searching = true
                    }
                }
                .buttonStyle(.plain).labelStyle(.iconOnly)
                .help(searching ? "Close task search" : "Search tasks")
            }
            if searching {
                TextField("Find a task", text: $search)
                    .focused($searchFocused)
                    .onAppear { searchFocused = true }
                    .onExitCommand { clearSearch() }
            }
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 16) {
                    if let goal {
                        Text("Goal").font(.headline)
                        TaskRow(
                            title: goal.objective, state: goal.status.rawValue.capitalized,
                            detail: goal.reason.isEmpty ? goal.milestone : goal.reason,
                            done: goal.status == .done, warning: goal.status == .blocked,
                        )
                    }
                    if let plan = tasks.checklist, !steps.isEmpty {
                        Text(plan.title.isEmpty ? "Plan" : plan.title).font(.headline)
                        ForEach(steps, id: \.offset) { _, step in
                            let label = step.status == .working ? "Working" : step.status.rawValue.capitalized
                            TaskRow(title: step.text, state: label, detail: "", done: step.status == .done)
                        }
                    }
                    if !workers.isEmpty {
                        Text("Delegated").font(.headline)
                        ForEach(workers) { child in
                            childTask(child)
                                .onAppear { visible.insert(child.id) }
                                .onDisappear { visible.remove(child.id) }
                        }
                    }
                    if tasks.children.isEmpty, tasks.goal == nil, tasks.checklist == nil {
                        ContentUnavailableView {
                            Label("No tasks yet", systemImage: "checklist")
                        } description: {
                            Text("Plans, goals and delegated work from this chapter appear here.")
                        }
                        .padding(.top, 50)
                    } else if goal == nil, steps.isEmpty, workers.isEmpty {
                        ContentUnavailableView {
                            Label("No matching tasks", systemImage: "magnifyingglass")
                        } actions: {
                            Button("Clear Filters") {
                                clearSearch()
                                filter = .all
                            }
                        }
                        .padding(.top, 30)
                    }
                }.padding(.vertical, 10)
            }
        }
        .padding(15)
        .sheet(item: $selected) { child in
            TaskReport(page: page, lineage: tasks.lineage, id: child.id)
        }
        .task(id: active) {
            statuses = [:]
            while !active.isEmpty, !Task.isCancelled {
                var result: [String: LinkedWorkerStatus] = [:]
                for request in active {
                    let reply = try? await book.daemon.statuses(request, on: page.target.domain)
                    guard !Task.isCancelled else { return }
                    for child in reply?.children ?? [] {
                        result[child.session] = child.status
                    }
                }
                statuses = result
                do { try await Task.sleep(for: .seconds(5)) } catch { return }
            }
        }
    }

    private func clearSearch() {
        searchFocused = false
        search = ""
        searching = false
    }

    private func childTask(_ child: LinkedChild) -> some View {
        let live = child.finished ? nil : statuses[child.id]
        let label = switch live {
        case .question: "Needs input"
        case .running: "Running"
        case .unknown: "Status unavailable"
        case nil: child.status.isEmpty ? "Delegated" : child.status.capitalized
        }
        return VStack(alignment: .leading, spacing: 6) {
            TaskRow(
                title: child.task.isEmpty ? "Delegated task" : child.task, state: label,
                detail: [child.machine ?? "", child.id].filter { !$0.isEmpty }.joined(separator: " · "),
                done: child.status == "done", warning: live == .question || child.status == "error",
            )
            if tasks.reports[child.id] != nil {
                Button(child.finished ? "View Report" : "View Update") { selected = child }
                    .buttonStyle(.link).padding(.leading, 25)
                    .accessibilityHint(Text(child.task))
            }
        }
    }
}

/// Read from this page even as the task updates. Never open a child
/// session or show text from another history with the same worker ID.
private struct TaskReport: View {
    let page: Page
    let lineage: String
    let id: String
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            if let tasks = page.tasks, tasks.lineage == lineage,
               let child = tasks.children.first(where: { $0.id == id }),
               let text = tasks.reports[id]
            {
                HStack {
                    Text(child.finished ? "Task Report" : "Task Update").font(.title2.bold())
                    Spacer()
                    Text(child.status.capitalized).foregroundStyle(.secondary)
                }
                ScrollView {
                    VStack(alignment: .leading, spacing: 14) {
                        Text(verbatim: child.task).fontWeight(.medium)
                        Divider()
                        Text(verbatim: text)
                        Text([child.machine ?? "", id].filter { !$0.isEmpty }.joined(separator: " · "))
                            .font(.caption.monospaced()).foregroundStyle(.secondary)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading).textSelection(.enabled)
                }
                HStack {
                    CopyText(text: text)
                    if text.utf8.count + 64 > 65536 {
                        Text("The server may have shortened this report.").font(.caption)
                    }
                    Spacer()
                    close
                }
            } else {
                ContentUnavailableView("No current report", systemImage: "text.page")
                close
            }
        }
        .padding(24).frame(width: 500, height: 380)
    }

    private var close: some View {
        Button("Done") { dismiss() }.keyboardShortcut(.defaultAction)
    }
}

private struct TaskRow: View {
    let title: String
    let state: String
    let detail: String
    let done: Bool
    var warning = false
    @State private var expanded = false

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Image(systemName: done ? "checkmark.circle.fill" : warning ? "exclamationmark.circle" : "circle.dotted")
                .foregroundStyle(done ? .green : warning ? .orange : Color.secondary)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                Button { expanded.toggle() } label: {
                    Text(title).fontWeight(.medium).lineLimit(expanded ? nil : 2)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                Text(state).font(.callout).foregroundStyle(.secondary)
                if expanded, !detail.isEmpty {
                    Text(detail).font(.caption).textSelection(.enabled).foregroundStyle(.secondary)
                }
            }
        }.contextMenu { CopyText(text: title) }
    }
}
