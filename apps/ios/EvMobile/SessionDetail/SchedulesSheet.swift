import EvKit
import SwiftUI

@MainActor @Observable
final class AssistantSchedules {
    static let example = "Check the build every 30 minutes for the next two hours."

    let client: EvClient
    private(set) var rows: [Schedule]?
    /// A failed discovery is retryable; only an explicit unsupported response
    /// hides the menu. Keep the entry while a retry is in flight or cancelled.
    private(set) var canOpen = false
    private(set) var busy = false
    private(set) var notice: ErrorText?

    init(client: EvClient) { self.client = client }

    func refresh() async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        await read()
    }

    private func read() async {
        do {
            let loaded = try await client.schedules()
            guard !Task.isCancelled else { return }
            rows = loaded
            canOpen = loaded != nil
            notice = nil
        } catch {
            guard !Task.isCancelled, let error = ErrorText(error) else { return }
            notice = error.of("Could not load schedules")
            canOpen = true
        }
    }

    enum Action: String {
        case pause = "Pause", resume = "Resume", cancel = "Cancel schedule", delete = "Delete"

        var isDestructive: Bool { self == .cancel || self == .delete }

        var question: String { self == .cancel ? "Cancel this schedule?" : "Delete this schedule?" }

        static func available(for row: Schedule) -> [Self] {
            switch row.state {
            case "active" where row.interval != nil: [.pause, .cancel]
            case "paused" where row.interval != nil: [.resume, .cancel]
            case "cancelled", "expired", "exhausted": [.delete]
            default: []
            }
        }
    }

    func apply(_ action: Action, to row: Schedule) async {
        guard !busy, Action.available(for: row).contains(action) else { return }
        busy = true
        defer { busy = false }
        notice = nil
        do {
            if action == .delete {
                try await client.deleteSchedule(row.id)
            } else if let revision = row.interval?.revision {
                switch action {
                case .pause: try await client.pauseSchedule(row.id, revision: revision)
                case .resume: try await client.resumeSchedule(row.id, revision: revision)
                case .cancel: try await client.cancelSchedule(row.id, revision: revision)
                case .delete: break
                }
            }
            await read()
        } catch let error as EvError where error.status == 409 {
            await read()
            notice = ErrorText(summary: "This schedule changed.", detail: notice?.summary)
        } catch {
            notice = ErrorText(error)?.of("Could not change the schedule")
        }
    }
}

struct SchedulesSheet: View {
    let model: AssistantSchedules
    @Environment(\.dismiss) private var dismiss
    @State private var confirmation: Confirmation?

    private struct Confirmation {
        let action: AssistantSchedules.Action
        let row: Schedule
    }

    var body: some View {
        NavigationStack {
            List {
                if let notice = model.notice {
                    Text(notice.summary).foregroundStyle(Theme.inkDim).errorDetail(notice)
                }
                if let rows = model.rows {
                    if rows.isEmpty {
                        VStack(alignment: .leading, spacing: Space.close) {
                            Text("No schedules").font(.headline)
                            Text("Ask the assistant to set one up. For example:")
                            Text(AssistantSchedules.example).foregroundStyle(Theme.inkDim)
                        }
                        .listRowBackground(Theme.raised)
                    }
                    ForEach(rows) { row in
                        scheduleRow(row).listRowBackground(Theme.raised)
                    }
                } else if model.busy {
                    ProgressView()
                } else if model.canOpen {
                    if model.notice == nil {
                        Text("Schedules haven’t loaded yet.")
                    }
                    Button("Retry") { Task { await model.refresh() } }
                } else if model.notice == nil {
                    Text("Schedules aren’t available on this machine.")
                }
            }
            .paper()
            .navigationTitle("Schedules")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .refreshable { await model.refresh() }
            .task { await model.refresh() }
            .alert(
                confirmation?.action.question ?? "", isPresented: Binding(
                    get: { confirmation != nil }, set: { if !$0 { confirmation = nil } }
                ), presenting: confirmation
            ) { target in
                Button(target.action.rawValue, role: .destructive) { apply(target.action, to: target.row) }
                Button("Keep schedule", role: .cancel) {}
            } message: { target in
                if target.action == .cancel {
                    Text("This stops future runs. A run that already started can finish.")
                } else {
                    Text("This removes the schedule and its run history.")
                }
            }
        }
    }

    private func scheduleRow(_ row: Schedule) -> some View {
        let actions = AssistantSchedules.Action.available(for: row)
        return VStack(alignment: .leading, spacing: Space.close) {
            Text(row.instruction ?? (row.state == "unreadable" ? "Unreadable schedule" : "Schedule"))
                .font(.headline)
            VStack(alignment: .leading, spacing: Space.tight) {
                if let error = row.error { Text(error) }
                if let seconds = row.interval?.seconds, let period = Self.period.string(from: TimeInterval(seconds)) {
                    Text("Every \(period)")
                }
                if let deferral = row.putOff {
                    Text("Put off: \(deferral.reason)")
                } else if let next = row.nextRun {
                    Text("Next run: \(date(next))")
                } else if row.state == "active" {
                    Text("No next run")
                }
                if row.state != "active", row.state != "unreadable" {
                    Text(row.state.capitalized)
                }
                if let expires = row.expires { Text("Ends: \(date(expires))") }
            }
            .font(.subheadline)
            .foregroundStyle(Theme.inkDim)
            if !actions.isEmpty {
                Menu("Actions", systemImage: "ellipsis.circle") {
                    ForEach(actions, id: \.self) { action in
                        Button(action.rawValue, role: action.isDestructive ? .destructive : nil) {
                            if action.isDestructive {
                                confirmation = Confirmation(action: action, row: row)
                            } else {
                                apply(action, to: row)
                            }
                        }
                    }
                }
                .disabled(model.busy)
                .accessibilityHint(row.instruction ?? "")
            }
        }
        .padding(.vertical, Space.tight)
    }

    private func apply(_ action: AssistantSchedules.Action, to row: Schedule) {
        Task { await model.apply(action, to: row) }
    }

    private func date(_ epoch: Int64) -> String {
        Date(timeIntervalSince1970: TimeInterval(epoch)).formatted(date: .abbreviated, time: .shortened)
    }

    private static let period: DateComponentsFormatter = {
        let formatter = DateComponentsFormatter()
        formatter.allowedUnits = [.day, .hour, .minute, .second]
        formatter.unitsStyle = .full
        return formatter
    }()
}
