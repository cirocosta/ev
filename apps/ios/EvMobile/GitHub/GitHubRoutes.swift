import EvKit
import SwiftUI

/// Where a GitHub page leads. Every page is bound to the server that
/// serves it and the repository it shows: the same number on another
/// server or repository is another thing.
enum GitHubRoute: Hashable {
    case repository(URL, GitHub.Repository)
    case list(URL, GitHub.Repository, GitHub.Kind, defaultBranch: String? = nil)
    case item(URL, GitHub.Repository, GitHub.Kind, Int)
    case checks(URL, GitHub.Repository, Int)
    case changes(URL, GitHub.Repository, Int)
    case job(JobRoute)

    /// The server whose page it is.
    var server: URL {
        switch self {
        case let .repository(server, _), let .list(server, _, _, _), let .item(server, _, _, _),
             let .checks(server, _, _), let .changes(server, _, _): server
        case let .job(job): job.server
        }
    }
}

/// A job of a workflow run, from a check of a pull request's head.
struct JobRoute: Hashable {
    let server: URL
    let repository: GitHub.Repository
    let pull: Int
    let headSha: String
    let name: String
    let run: GitHub.ActionsRun
}

/// The pages behind each route.
struct GitHubDestination: View {
    let route: GitHubRoute
    let model: SessionsModel
    /// Opens the new session page with a repository input and optional draft.
    let start: (URL, EvClient.Repository, String?, [EvClient.GitHubIssueInput]) -> Void

    var body: some View {
        switch route {
        case let .repository(server, repository):
            if let client = model.client(for: server) {
                RepositoryPage(client: client, server: server, repository: repository)
            }
        case let .list(server, repository, kind, branch):
            if let client = model.client(for: server) {
                ItemListPage(
                    client: client, server: server, repository: repository, kind: kind,
                    warm: model.machines.first { $0.id == server }?.info?.capabilities
                        .contains(GitHub.warmPullsCapability) == true,
                    defaultBranch: branch, start: start
                )
            }
        case let .item(server, repository, kind, number):
            if let client = model.client(for: server) {
                ItemPage(
                    client: client, server: server, repository: repository, kind: kind, number: number,
                    issueInputsSupported: model.machines.first { $0.id == server }?.info?.capabilities
                        .contains(GitHub.issueInputCapability) == true,
                    start: start
                )
            }
        case let .checks(server, repository, pull):
            if let client = model.client(for: server) {
                ChecksPage(client: client, server: server, repository: repository, pull: pull)
            }
        case let .changes(server, repository, pull):
            if let client = model.client(for: server) {
                PullChangesPage(client: client, repository: repository, number: pull)
            }
        case let .job(job):
            if let client = model.client(for: job.server) {
                JobPage(client: client, route: job)
            }
        }
    }
}

/// The repositories each server is configured for. A server without
/// GitHub, or older than the GitHub routes, has none.
@MainActor @Observable
final class GitHubCatalog {
    private(set) var found: [URL: [GitHub.Repository]] = [:]

    func load(_ machines: [Machine]) async {
        for machine in machines {
            found[machine.id] = await (try? machine.client.githubConnection())?.repositories ?? []
        }
    }
}

/// The configured repositories, in the library; nothing when there are
/// none. The library loads the catalog: an empty section never appears,
/// so it could not load itself.
struct GitHubSection: View {
    let model: SessionsModel
    let catalog: GitHubCatalog

    var body: some View {
        let machines = model.machines.filter { !(catalog.found[$0.id] ?? []).isEmpty }
        if !machines.isEmpty {
            Section("GitHub") {
                ForEach(machines, id: \.id) { machine in
                    ForEach(catalog.found[machine.id] ?? []) { repository in
                        NavigationLink(value: GitHubRoute.repository(machine.id, repository)) {
                            Label {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(repository.fullName)
                                    if machines.count > 1 {
                                        Text(machine.name).font(.caption).foregroundStyle(Theme.inkDim)
                                    }
                                }
                            } icon: {
                                Image(systemName: "chevron.left.forwardslash.chevron.right")
                            }
                        }
                        .accessibilityIdentifier("github-repo-\(repository.name)")
                        .listRowBackground(Theme.raised)
                    }
                }
            }
        }
    }
}

/// A repository: its issues and pull requests.
struct RepositoryPage: View {
    let client: EvClient
    let server: URL
    let repository: GitHub.Repository
    @State private var creating = false
    @State private var details = GitHub.Retained<GitHub.RepositoryInfo>()

    var body: some View {
        List {
            Section {
                NavigationLink(value: GitHubRoute.list(
                    server,
                    repository,
                    .issue,
                    defaultBranch: details.value?.viewer?.defaultBranch
                )) {
                    row("Issues", symbol: "smallcircle.filled.circle", count: details.value?.openIssues)
                }
                .accessibilityIdentifier("github-issues")
                NavigationLink(value: GitHubRoute.list(server, repository, .pull)) {
                    row("Pull Requests", symbol: "arrow.triangle.pull", count: details.value?.openPulls)
                }
                .accessibilityIdentifier("github-pulls")
            }
            .listRowBackground(Theme.raised)
            Section {
                Button("New Issue", systemImage: "square.and.pencil") { creating = true }
                    .accessibilityIdentifier("github-new-issue")
            }
            .listRowBackground(Theme.raised)
        }
        .scrollContentBackground(.hidden)
        .background { Theme.background.ignoresSafeArea() }
        .navigationTitle(repository.fullName)
        .navigationBarTitleDisplayMode(.inline)
        .task { await loadCounts() }
        .task(id: issues) { await client.prefetchGitHubOpen(issues) }
        .refreshable { await loadCounts() }
        .sheet(isPresented: $creating) {
            WriteSheet(
                client: client, repository: repository,
                target: GitHub.DraftTarget(server: server, repository: repository, purpose: "new-issue"),
                done: { _ in
                    Task {
                        await client.forgetGitHubOpen(issues)
                        await loadCounts()
                    }
                }
            )
        }
    }

    private var issues: GitHub.ListQuery {
        GitHub.ListQuery(server: server, repository: repository, kind: .issue, state: "open")
    }

    private func row(_ title: LocalizedStringKey, symbol: String, count: Int?) -> some View {
        LabeledContent {
            if let count {
                Text(count.formatted())
                    .monospacedDigit()
                    .foregroundStyle(Theme.inkDim)
                    .accessibilityLabel("\(count) open")
            }
        } label: {
            Label(title, systemImage: symbol)
        }
    }

    private func loadCounts() async {
        let generation = details.begin()
        let result: Result<GitHub.RepositoryInfo, Error>
        do {
            result = try await .success(client.githubRepository(repository))
        } catch {
            result = .failure(error)
        }
        guard !Task.isCancelled else { return }
        details.apply(generation, result)
    }
}

/// A state as a small label: draft, open, closed and merged each look
/// their own.
struct StateChip: View {
    let state: String

    var body: some View {
        Text(state.capitalized)
            .font(.caption.weight(.semibold))
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .foregroundStyle(color)
            .background(color.opacity(0.14), in: .capsule)
            .accessibilityIdentifier("state-\(state)")
    }

    private var color: Color {
        switch state {
        case "open": Theme.running
        case "merged": .purple
        case "draft": Theme.inkDim
        default: Theme.failed
        }
    }
}

/// An outcome as a symbol, distinct for each conclusion.
struct OutcomeGlyph: View {
    let outcome: String

    var body: some View {
        Image(systemName: symbol)
            .foregroundStyle(color)
            .accessibilityLabel(outcome.replacingOccurrences(of: "_", with: " "))
    }

    private var symbol: String {
        switch outcome {
        case "passed": "checkmark.circle.fill"
        case "failed": "xmark.circle.fill"
        case "pending": "clock"
        case "cancelled": "slash.circle"
        case "timed_out": "timer"
        case "action_required": "exclamationmark.circle"
        case "skipped": "arrow.uturn.right.circle"
        case "neutral": "minus.circle"
        default: "questionmark.circle"
        }
    }

    private var color: Color {
        switch outcome {
        case "passed": Theme.running
        case "failed", "timed_out", "cancelled", "action_required": Theme.failed
        case "pending": Theme.waiting
        default: Theme.inkDim
        }
    }
}
