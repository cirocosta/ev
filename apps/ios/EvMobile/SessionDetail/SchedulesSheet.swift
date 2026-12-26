import EvKit
import SwiftUI

/// A session's timers and tickers, an assistant's across its chapters.
@MainActor @Observable
final class SessionSchedules {
    static let example = "Check the build every 30 minutes for the next two hours."

    let client: EvClient
    let session: String
    private(set) var rows: [Schedule]?
    /// A failed discovery is retryable; only an explicit unsupported response
    /// hides the menu. Keep the entry while a retry is in flight or cancelled.
    private(set) var canOpen = false
    private(set) var busy = false
    private(set) var notice: ErrorText?

    init(client: EvClient, session: String) {
        self.client = client
        self.session = session
    }

    func refresh() async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        await read()
    }

    private func read() async {
        do {
            let loaded = try await client.schedules(of: session)
            guard !Task.isCancelled else { return }
            rows = loaded?.nextFirst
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

        var isDestructive: Bool {
            self == .cancel || self == .delete
        }

        var question: String {
            self == .cancel ? "Cancel this schedule?" : "Delete this schedule?"
        }

        static func available(for row: Schedule) -> [Self] {
            switch row.state {
            // a timer has one run, which cancelling stops.
            case "active" where row.isTimer: [.cancel]
            case "active" where row.interval != nil: [.pause, .cancel]
            case "paused" where row.interval != nil: [.resume, .cancel]
            case "cancelled", "expired", "exhausted", "done": [.delete]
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
    let model: SessionSchedules
    @Environment(\.dismiss) private var dismiss
    @State private var confirmation: Confirmation?

    private struct Confirmation {
        let action: SessionSchedules.Action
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
                            Text("Ask in the session to set one up. For example:")
                            Text(SessionSchedules.example).foregroundStyle(Theme.inkDim)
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
                    get: { confirmation != nil }, set: {
                        if !$0 {
                            confirmation = nil
                        }
                    }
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
        let actions = SessionSchedules.Action.available(for: row)
        return VStack(alignment: .leading, spacing: Space.tight) {
            Text(row.instruction ?? (row.state == "unreadable" ? "Unreadable schedule" : "Schedule"))
                .foregroundStyle(row.canRun ? Theme.ink : Theme.inkDim)
            Group {
                Text(row.when())
                if let last = row.lastRun() {
                    Text(last.text).foregroundStyle(last.failed ? Theme.failed : Theme.inkDim)
                }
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
                .font(.subheadline)
                .disabled(model.busy)
                .accessibilityHint(row.instruction ?? "")
                .padding(.top, Space.tight)
            }
        }
        .padding(.vertical, Space.tight)
    }

    private func apply(_ action: SessionSchedules.Action, to row: Schedule) {
        Task { await model.apply(action, to: row) }
    }
}

/// What a schedule's row says, in the words Desk uses.
extension Schedule {
    var isTimer: Bool {
        kind == "timer"
    }

    var canRun: Bool {
        state == "active" || state == "paused"
    }

    func when(now: Date = .now) -> String {
        let at = { (epoch: Int64?) in epoch.map { Self.moment($0, now: now) } ?? "an unknown time" }
        let every = "Every \(Self.period(interval?.seconds ?? 0))"
        switch state {
        case "active":
            let waits = putOff != nil && nextRun.map { TimeInterval($0) < now.timeIntervalSince1970 } == true
            let next = at(nextRun)
            return switch (isTimer, waits) {
            case (true, true): "Due since \(next), waits until the session is idle"
            case (true, false): "Once at \(next)"
            case (false, true): "\(every) until \(at(expires)) · waits until the session is idle"
            case (false, false): "\(every) until \(at(expires)) · next at \(next)"
            }
        case "paused": return "\(every) until \(at(expires)) · paused"
        case "done": return "Timer, done"
        case "exhausted": return "\(every), ended after its last allowed run"
        case "expired": return isTimer ? "Did not run before \(at(expires))" : "\(every), ended at \(at(expires))"
        case "cancelled": return error.map { "Ended: \($0)" } ?? "Cancelled"
        default: return error ?? state.capitalized
        }
    }

    /// What came of the latest run.
    func lastRun(now: Date = .now) -> (text: String, failed: Bool)? {
        guard let entry = history?.last else { return nil }
        let at = Self.moment(entry.run.occurrence.due, now: now)
        switch entry.observation.outcome?.status {
        case "done": return ("Last run \(at), finished", false)
        case "failed": return ("Last run \(at), failed", true)
        case .some: return ("Last run \(at), stopped", false)
        case nil where entry.observation.needsAttention == true: return ("Run of \(at) waits for you", false)
        case nil where ["queued", "delivered"].contains(entry.observation.delivery):
            return ("Run of \(at) is in progress", false)
        case nil: return nil
        }
    }

    private static func moment(_ epoch: Int64, now: Date) -> String {
        let date = Date(timeIntervalSince1970: TimeInterval(epoch))
        let isToday = Calendar.current.isDate(date, inSameDayAs: now)
        return date.formatted(date: isToday ? .omitted : .abbreviated, time: .shortened)
    }

    /// How it reads after "Every": "minute", "10 minutes".
    private static func period(_ seconds: Int64) -> String {
        let formatter = DateComponentsFormatter()
        formatter.allowedUnits = [.day, .hour, .minute, .second]
        formatter.unitsStyle = .full
        let text = formatter.string(from: TimeInterval(seconds)) ?? ""
        return text.hasPrefix("1 ") && !text.contains(",") ? String(text.dropFirst(2)) : text
    }
}

extension [Schedule] {
    /// What can still run, the next first, then what ended last.
    var nextFirst: [Schedule] {
        filter(\.canRun).sorted { ($0.nextRun ?? .max) < ($1.nextRun ?? .max) }
            + filter { !$0.canRun }.sorted { $0.lastDue > $1.lastDue }
    }
}

private extension Schedule {
    var lastDue: Int64 {
        history?.last?.run.occurrence.due ?? expires ?? 0
    }
}
