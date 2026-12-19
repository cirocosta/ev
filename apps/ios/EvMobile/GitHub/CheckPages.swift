import EvKit
import SwiftUI

/// The checks of a pull request's head: check runs and commit statuses,
/// with how much of each was read. Green only when both were read whole.
struct ChecksPage: View {
    let client: EvClient
    let server: URL
    let repository: GitHub.Repository
    let pull: Int
    /// Where the checks come from: the server, or a fixture.
    var fetch: (() async throws -> GitHub.Checks)?
    /// The last good read and how current it is. Given only by a fixture.
    @State var read = GitHub.Retained<GitHub.Checks>()

    var body: some View {
        List {
            if case let .stale(checked, reason) = read.phase {
                GitHubStaleStatus(checked: checked, reason: reason) { await load() }
            }
            if let checks = read.value {
                // a result not refreshed is not shown as the live one.
                let stale = read.phase.isStale
                Section {
                    HStack(spacing: Space.close) {
                        OutcomeGlyph(outcome: stale ? "unknown" : summaryOutcome(checks.summary)).font(.title2)
                        VStack(alignment: .leading, spacing: Space.hair) {
                            Text(stale ? "Last result: \(summaryText(checks))" : summaryText(checks))
                                .font(.headline)
                                .accessibilityIdentifier("checks-summary")
                            Text("\(checks.source == "head" ? "Head" : "Test merge") \(checks.headSha.prefix(7))")
                                .font(.caption.monospaced())
                                .foregroundStyle(Theme.inkDim)
                        }
                    }
                    .summaryRowInsets()
                    ForEach(checks.missing, id: \.source) { missing in
                        let source = missing.source == "statuses" ? "Statuses" : "Check runs"
                        Label("\(source) not read whole: \(missing.error)", systemImage: "exclamationmark.triangle")
                            .font(.footnote)
                            .foregroundStyle(Theme.waiting)
                            .summaryRowInsets()
                    }
                }
                .listRowBackground(Color.clear)
                if !checks.checkRuns.isEmpty {
                    Section("Check runs") {
                        ForEach(sorted(checks.checkRuns)) { run in
                            row(run, head: checks.headSha)
                                .summaryRowInsets()
                        }
                    }
                    .listRowBackground(Color.clear)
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
                            Group {
                                if let url = status.detailsUrl.flatMap(URL.init(string:)) {
                                    Link(destination: url) { line }
                                } else {
                                    line
                                }
                            }
                            .summaryRowInsets()
                        }
                    }
                    .listRowBackground(Color.clear)
                }
            } else if case let .gone(reason) = read.phase {
                GitHubGone(reason: reason) { await load() }
            } else if case let .failed(error) = read.phase {
                ContentUnavailableView {
                    Label("Could Not Load Checks", systemImage: "exclamationmark.triangle")
                } description: {
                    Text(error.summary).errorDetail(error)
                } actions: {
                    Button("Try Again") { Task { await load() } }
                }
                .listRowBackground(Color.clear)
            }
        }
        .listStyle(.plain)
        .listSectionSpacing(Space.block)
        .scrollContentBackground(.hidden)
        .background { Theme.background.ignoresSafeArea() }
        .overlay {
            if read.phase == .loading {
                ProgressView()
            }
        }
        .onChange(of: read.phase) { old, new in GitHub.ReadFreshness.announce(from: old, to: new) }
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
        let ticket = read.begin()
        let result: Result<GitHub.Checks, Error>
        do {
            let fresh = if let fetch {
                try await fetch()
            } else {
                try await client.githubChecks(repository, pull: pull)
            }
            result = .success(fresh)
        } catch {
            result = .failure(error)
        }
        read.apply(ticket, result)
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
    @State private var annotations = JobAnnotations()
    /// Whether the lines above the first error are shown.
    @State private var whole = false
    /// Makes each segment shown ready once, off the main actor.
    @State private var preparer = LogPreparer()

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
                HStack(spacing: Space.close) {
                    OutcomeGlyph(outcome: log.job?.outcome ?? chosen?.conclusion.map(outcome) ?? "pending")
                        .font(.title2)
                    VStack(alignment: .leading, spacing: Space.hair) {
                        Text(route.name).font(.headline)
                        Text(conclusionText)
                            .font(.footnote)
                            .foregroundStyle(Theme.inkDim)
                            .accessibilityIdentifier("job-conclusion")
                    }
                }
                .summaryRowInsets()
                if route.run.attempts.count > 1 {
                    Picker("Attempt", selection: $attempt) {
                        ForEach(route.run.attempts, id: \.attempt) { a in
                            Text("Attempt \(a.attempt)").tag(a.attempt)
                        }
                    }
                    .pickerStyle(.segmented)
                    .accessibilityIdentifier("attempt-picker")
                    .workItemInsets()
                }
            }
            .listRowBackground(Color.clear)
            if let job = log.job, !job.steps.isEmpty {
                Section("Steps") {
                    ForEach(job.steps, id: \.number) { step in
                        HStack {
                            OutcomeGlyph(outcome: step.conclusion.map(outcome) ?? "pending")
                            Text(step.name)
                                .fontWeight(step.number == job.failingStep ? .semibold : .regular)
                        }
                        .summaryRowInsets()
                    }
                }
                .listRowBackground(Color.clear)
            }
            if !annotations.value.isEmpty {
                Section("Annotations") {
                    ForEach(Array(annotations.value.enumerated()), id: \.offset) { _, note in
                        VStack(alignment: .leading, spacing: 2) {
                            Text([note.path, note.startLine.map { "line \($0)" }].compactMap(\.self)
                                .joined(separator: ":"))
                                .font(.caption.monospaced())
                            Text(note.message ?? "").font(.footnote)
                        }
                        .summaryRowInsets()
                    }
                }
                .listRowBackground(Color.clear)
            }
            Section("Log") {
                logBody
                    .workItemInsets()
            }
            .listRowBackground(Color.clear)
        }
        .listStyle(.plain)
        .listSectionSpacing(Space.block)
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
        // not a task tied to the attempt: late answers can still arrive,
        // but only the current requests can publish.
        .onChange(of: attempt, initial: true) { Task { await select() } }
        .task(id: LogPreparer.key(log)) { await preparer.prepare(log) }
    }

    @ViewBuilder
    private var logBody: some View {
        switch log.state {
        case .idle, .loading:
            ProgressView().frame(maxWidth: .infinity)
        case let .readable(segment):
            if let lines = preparer.lines(for: log) {
                readable(segment, lines)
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
                Text(message.summary).font(.footnote).foregroundStyle(Theme.failed).errorDetail(message)
                Button("Try Again") { retry() }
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
            Button("Earlier lines") { page(segment.offset, earlier: true) }.font(.footnote)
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

    private func key() -> GitHub.JobKey {
        GitHub.JobKey(
            server: route.server, repository: route.repository, headSha: route.headSha, runId: route.run.runId,
            attempt: attempt, jobId: jobId
        )
    }

    private func select() async {
        annotations.clear()
        whole = false
        await fetchWithAnnotations(log.select(key()))
    }

    private func fetchWithAnnotations(_ ticket: GitHub.LogTicket) async {
        // a retry's task may start after a newer selection.
        guard ticket.key == key(), ticket.generation == log.generation else { return }
        await annotations.load(for: ticket.key, currentKey: key) { [client] key in
            try? await client.githubJob(key.repository, job: key.jobId)
        } alongside: {
            await fetch(ticket)
        }
    }

    private func page(_ offset: Int, earlier: Bool = false) {
        guard log.selected == key(), let ticket = log.page(offset, earlier: earlier) else { return }
        Task { await fetch(ticket) }
    }

    private func retry() {
        guard let ticket = log.retry(for: key()) else { return }
        Task {
            if ticket.offset == nil && ticket.before == nil {
                await fetchWithAnnotations(ticket)
            } else {
                await fetch(ticket)
            }
        }
    }

    private func fetch(_ ticket: GitHub.LogTicket) async {
        guard ticket.key == key(), ticket.generation == log.generation else { return }
        let result: Result<GitHub.Log, Error>
        do {
            result = try await .success(client.githubLog(
                ticket.key.repository, job: ticket.key.jobId, offset: ticket.offset, before: ticket.before
            ))
        } catch {
            result = .failure(error)
        }
        guard ticket.key == key() else { return }
        log.apply(ticket, result)
    }
}

@MainActor
@Observable
final class JobAnnotations {
    private(set) var value: [GitHub.Annotation] = []
    // a new selection or an annotation-bearing retry supersedes this read;
    // paging the same attempt does not.
    @ObservationIgnored private var request = 0

    func clear() {
        value = []
    }

    func load(
        for key: GitHub.JobKey,
        currentKey: () -> GitHub.JobKey,
        fetch: @Sendable (GitHub.JobKey) async -> GitHub.JobDetail?,
        alongside fetchLog: () async -> Void
    ) async {
        request += 1
        let token = request
        async let notes = fetch(key)
        await fetchLog()
        if let detail = await notes, token == request, key == currentKey(), detail.job.id == key.jobId {
            value = detail.annotations
        }
    }
}
