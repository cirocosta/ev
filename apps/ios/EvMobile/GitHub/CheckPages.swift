import EvKit
import SwiftUI

/// The checks of a pull request's head: check runs and commit statuses,
/// with how much of each was read. Green only when both were read whole.
struct ChecksPage: View {
    let client: EvClient
    let server: URL
    let repository: GitHub.Repository
    let pull: Int
    @State private var checks: GitHub.Checks?
    @State private var error: String?
    @State private var generation = 0

    var body: some View {
        List {
            if let checks {
                Section {
                    HStack(spacing: 10) {
                        OutcomeGlyph(outcome: summaryOutcome(checks.summary)).font(.title2)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(summaryText(checks)).font(.headline)
                                .accessibilityIdentifier("checks-summary")
                            Text("\(checks.source == "head" ? "Head" : "Test merge") \(checks.headSha.prefix(7))")
                                .font(.caption.monospaced())
                                .foregroundStyle(Theme.inkDim)
                        }
                    }
                    ForEach(checks.missing, id: \.source) { missing in
                        let source = missing.source == "statuses" ? "Statuses" : "Check runs"
                        Label("\(source) not read whole: \(missing.error)", systemImage: "exclamationmark.triangle")
                            .font(.footnote)
                            .foregroundStyle(Theme.waiting)
                    }
                }
                .listRowBackground(Theme.raised)
                if !checks.checkRuns.isEmpty {
                    Section("Check runs") {
                        ForEach(sorted(checks.checkRuns)) { run in
                            row(run, head: checks.headSha)
                        }
                    }
                    .listRowBackground(Theme.raised)
                }
                if !checks.statuses.isEmpty {
                    Section("Statuses") {
                        ForEach(checks.statuses) { status in
                            let line = HStack {
                                OutcomeGlyph(outcome: status.outcome)
                                VStack(alignment: .leading) {
                                    Text(status.name)
                                    if let description = status.description {
                                        Text(description).font(.caption).foregroundStyle(Theme.inkDim)
                                    }
                                }
                            }
                            if let url = status.detailsUrl.flatMap(URL.init(string:)) {
                                Link(destination: url) { line }
                            } else {
                                line
                            }
                        }
                    }
                    .listRowBackground(Theme.raised)
                }
            } else if let error {
                ContentUnavailableView {
                    Label("Could Not Load Checks", systemImage: "exclamationmark.triangle")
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
            if checks == nil, error == nil {
                ProgressView()
            }
        }
        .navigationTitle("Checks")
        .navigationSubtitle("\(repository.fullName)#\(String(pull))")
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await load() }
        .task { await load() }
    }

    @ViewBuilder
    private func row(_ run: GitHub.CheckRun, head: String) -> some View {
        let line = HStack {
            OutcomeGlyph(outcome: run.outcome)
            VStack(alignment: .leading, spacing: 2) {
                Text(run.name)
                Text(detail(run)).font(.caption).foregroundStyle(Theme.inkDim)
            }
        }
        Group {
            if let actions = run.actions {
                NavigationLink(value: GitHubRoute.job(JobRoute(
                    server: server, repository: repository, pull: pull, headSha: head, name: run.name, run: actions
                ))) { line }
            } else if let url = run.detailsUrl.flatMap(URL.init(string:)) {
                // another provider: its page has the details.
                Link(destination: url) { line }
            } else {
                line
            }
        }
        .accessibilityIdentifier("check-\(run.name)")
    }

    private func detail(_ run: GitHub.CheckRun) -> String {
        var parts = [run.outcome.replacingOccurrences(of: "_", with: " ").capitalized, run.provider]
        if let attempt = run.actions?.attempt {
            parts.append("attempt \(attempt)")
        }
        return parts.joined(separator: " · ")
    }

    /// Failures first: they are what a person opens checks for.
    private func sorted(_ runs: [GitHub.CheckRun]) -> [GitHub.CheckRun] {
        let rank = ["failed": 0, "timed_out": 0, "cancelled": 1, "action_required": 1, "pending": 2]
        return runs.sorted { (rank[$0.outcome] ?? 3, $0.name) < (rank[$1.outcome] ?? 3, $1.name) }
    }

    private func summaryOutcome(_ summary: String) -> String {
        switch summary {
        case "failed": "failed"
        case "passed": "passed"
        case "pending": "pending"
        default: "unknown"
        }
    }

    private func summaryText(_ checks: GitHub.Checks) -> String {
        let failing = checks.checkRuns.filter { ["failed", "timed_out"].contains($0.outcome) }.map(\.name)
            + checks.statuses.filter { $0.outcome == "failed" }.map(\.name)
        switch checks.summary {
        case "failed": return failing.isEmpty ? "Checks failed" : "\(failing.joined(separator: ", ")) failed"
        case "passed": return "All checks passed"
        case "pending": return "Checks are running"
        case "empty": return "No checks reported"
        case "partial": return "Not every check could be read"
        default: return "Some results are unrecognized"
        }
    }

    private func load() async {
        generation += 1
        let mine = generation
        do {
            let fresh = try await client.githubChecks(repository, pull: pull)
            guard mine == generation else { return }
            checks = fresh
            error = nil
        } catch {
            guard mine == generation else { return }
            self.error = error.localizedDescription
        }
    }
}

/// An Actions job: its conclusion, attempts, failing step, annotations
/// and log. Choosing an attempt shows that attempt's job; a late answer
/// for an attempt no longer chosen is dropped.
struct JobPage: View {
    let client: EvClient
    let route: JobRoute
    @State private var log = GitHub.LogModel()
    @State private var attempt: Int
    @State private var annotations: [GitHub.Annotation] = []
    /// Whether the lines above the first error are shown.
    @State private var whole = false
    /// The segment on screen, made ready once, and which one it is.
    @State private var lines: (key: LogLines.Key, lines: LogLines)?

    init(client: EvClient, route: JobRoute) {
        self.client = client
        self.route = route
        // 0: not known yet, as when the run's jobs could not be read; the
        // log's answer says which attempt it is.
        _attempt = State(initialValue: route.run.attempt ?? route.run.attempts.last?.attempt ?? 0)
    }

    var body: some View {
        List {
            Section {
                HStack(spacing: 10) {
                    OutcomeGlyph(outcome: log.job?.outcome ?? chosen?.conclusion.map(outcome) ?? "pending")
                        .font(.title2)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(route.name).font(.headline)
                        Text(conclusionText)
                            .font(.footnote)
                            .foregroundStyle(Theme.inkDim)
                            .accessibilityIdentifier("job-conclusion")
                    }
                }
                if route.run.attempts.count > 1 {
                    Picker("Attempt", selection: $attempt) {
                        ForEach(route.run.attempts, id: \.attempt) { a in
                            Text("Attempt \(a.attempt)").tag(a.attempt)
                        }
                    }
                    .pickerStyle(.segmented)
                    .accessibilityIdentifier("attempt-picker")
                }
            }
            .listRowBackground(Theme.raised)
            if let job = log.job, !job.steps.isEmpty {
                Section("Steps") {
                    ForEach(job.steps, id: \.number) { step in
                        HStack {
                            OutcomeGlyph(outcome: step.conclusion.map(outcome) ?? "pending")
                            Text(step.name)
                                .fontWeight(step.number == job.failingStep ? .semibold : .regular)
                        }
                    }
                }
                .listRowBackground(Theme.raised)
            }
            if !annotations.isEmpty {
                Section("Annotations") {
                    ForEach(Array(annotations.enumerated()), id: \.offset) { _, note in
                        VStack(alignment: .leading, spacing: 2) {
                            Text([note.path, note.startLine.map { "line \($0)" }].compactMap(\.self)
                                .joined(separator: ":"))
                                .font(.caption.monospaced())
                            Text(note.message ?? "").font(.footnote)
                        }
                    }
                }
                .listRowBackground(Theme.raised)
            }
            Section("Log") {
                logBody
            }
            .listRowBackground(Theme.raised)
        }
        .scrollContentBackground(.hidden)
        .background { Theme.background.ignoresSafeArea() }
        .navigationTitle(route.name)
        .navigationSubtitle("\(route.repository.fullName)#\(String(route.pull))")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if let url = log.job?.htmlUrl.flatMap(URL.init(string:)) {
                ToolbarItem(placement: .topBarTrailing) {
                    Link(destination: url) { Label("Open on GitHub", systemImage: "safari") }
                }
            }
        }
        // not a task tied to the attempt: an answer for an attempt no
        // longer chosen still arrives, and the log model drops it.
        .onChange(of: attempt, initial: true) { Task { await select() } }
        .task(id: linesKey) { await prepare() }
    }

    @ViewBuilder
    private var logBody: some View {
        switch log.state {
        case .idle, .loading:
            ProgressView().frame(maxWidth: .infinity)
        case let .readable(segment):
            if let ready = lines, ready.key == linesKey {
                readable(segment, ready.lines)
            } else {
                ProgressView().frame(maxWidth: .infinity)
            }
        case .notYet:
            Text("The job has not finished; its log is not available yet.").font(.footnote)
        case .inaccessible:
            Text("The server's GitHub credential may not read this log.").font(.footnote)
        case .unavailable:
            Text("GitHub no longer has this log, or never kept it.").font(.footnote)
        case .tooLarge:
            Text("The log is too large to read here; open it on GitHub.").font(.footnote)
        case let .failed(message):
            VStack(alignment: .leading) {
                Text(message).font(.footnote).foregroundStyle(Theme.failed)
                Button("Try Again") { Task { await select() } }
            }
        }
    }

    private var chosen: GitHub.Attempt? {
        route.run.attempts.first { $0.attempt == attempt }
    }

    private var jobId: Int {
        chosen?.jobId ?? route.run.jobId
    }

    /// The conclusion stays in view whatever the log's state.
    private var conclusionText: String {
        let conclusion = log.job?.conclusion ?? chosen?.conclusion ?? "running"
        let failing = log.job?.steps.first { $0.number == log.job?.failingStep }?.name
        let shown = log.job?.attempt ?? attempt
        return [shown > 0 ? "Attempt \(shown)" : nil, conclusion, failing.map { "failed at \($0)" }]
            .compactMap(\.self).joined(separator: " · ")
    }

    private func outcome(_ conclusion: String) -> String {
        switch conclusion {
        case "success": "passed"
        case "failure", "startup_failure": "failed"
        case "timed_out", "cancelled", "action_required", "skipped", "neutral": conclusion
        default: "unknown"
        }
    }

    @ViewBuilder
    private func readable(_ segment: GitHub.Segment, _ lines: LogLines) -> some View {
        let hidden = whole ? 0 : lines.hidden
        if hidden > 0 {
            // the failing line first: what came before is a tap away.
            Button("Show \(hidden) earlier lines") { whole = true }.font(.footnote)
                .accessibilityIdentifier("log-earlier")
        } else if segment.offset > 0 {
            Button("Earlier lines") { page(max(0, segment.offset - 48 * 1024)) }.font(.footnote)
        }
        ScrollView(.horizontal) {
            Text(hidden > 0 ? lines.focused : lines.whole)
                .font(.caption2.monospaced())
                .textSelection(.enabled)
                .fixedSize(horizontal: true, vertical: false)
        }
        .accessibilityIdentifier("log-text")
        if segment.end < segment.total {
            Button("Later lines") { page(segment.end) }.font(.footnote)
        }
    }

    /// The segment on screen, if one is: what `lines` must have been made from.
    private var linesKey: LogLines.Key? {
        guard case let .readable(segment) = log.state else { return nil }
        return LogLines.Key(job: log.selected, generation: log.generation, offset: segment.offset, end: segment.end)
    }

    /// Makes the segment on screen ready, away from the main actor, and
    /// shows it only if it is still the one on screen.
    private func prepare() async {
        guard let key = linesKey, lines?.key != key, case let .readable(segment) = log.state else { return }
        let text = segment.text
        let made = await Task.detached(priority: .userInitiated) { LogLines(text) }.value
        if linesKey == key {
            lines = (key, made)
        }
    }

    private func key() -> GitHub.JobKey {
        GitHub.JobKey(
            server: route.server, repository: route.repository, headSha: route.headSha, runId: route.run.runId,
            attempt: attempt, jobId: jobId
        )
    }

    private func select() async {
        annotations = []
        whole = false
        let ticket = log.select(key())
        async let notes = try? client.githubJob(route.repository, job: ticket.key.jobId)
        await fetch(ticket)
        if let detail = await notes, detail.job.id == jobId {
            annotations = detail.annotations
        }
    }

    private func page(_ offset: Int) {
        guard let ticket = log.page(offset) else { return }
        Task { await fetch(ticket) }
    }

    private func fetch(_ ticket: GitHub.LogTicket) async {
        let result: Result<GitHub.Log, Error>
        do {
            result = try await .success(client.githubLog(
                ticket.key.repository, job: ticket.key.jobId, offset: ticket.offset
            ))
        } catch {
            result = .failure(error)
        }
        log.apply(ticket, result)
    }
}
