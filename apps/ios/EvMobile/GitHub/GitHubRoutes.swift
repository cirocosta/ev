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
    let open: (GitHubRoute) -> Void
    /// Opens the new session page with a repository input and optional draft.
    let start: (URL, EvClient.Repository, String?, [EvClient.GitHubIssueInput]) -> Void

    var body: some View {
        switch route {
        case let .repository(server, repository):
            if let client = model.client(for: server) {
                RepositoryPage(
                    client: client, server: server, repository: repository, warmPulls: warmPulls(on: server),
                    supportsImages: supportsImages(on: server),
                    splitRepositoryRead: model.machines.first { $0.id == server }?.info?.capabilities
                        .contains(GitHub.repositoryViewsCapability) == true,
                    open: open
                )
            }
        case let .list(server, repository, kind, branch):
            if let client = model.client(for: server) {
                ItemListPage(
                    client: client, server: server, repository: repository, kind: kind,
                    warm: warmPulls(on: server),
                    defaultBranch: branch, start: start
                )
            }
        case let .item(server, repository, kind, number):
            if let client = model.client(for: server) {
                ItemPage(
                    client: client, server: server, repository: repository, kind: kind, number: number,
                    issueInputsSupported: model.machines.first { $0.id == server }?.info?.capabilities
                        .contains(GitHub.issueInputCapability) == true,
                    supportsImages: supportsImages(on: server),
                    start: start
                )
            }
        case let .checks(server, repository, pull):
            if let client = model.client(for: server) {
                ChecksPage(client: client, server: server, repository: repository, pull: pull)
            }
        case let .changes(server, repository, pull):
            if let client = model.client(for: server) {
                PullChangesPage(
                    client: client, repository: repository, number: pull, supportsImages: supportsImages(on: server)
                )
            }
        case let .job(job):
            if let client = model.client(for: job.server) {
                JobPage(client: client, route: job)
            }
        }
    }

    private func warmPulls(on server: URL) -> Bool {
        model.machines.first { $0.id == server }?.info?.capabilities.contains(GitHub.warmPullsCapability) == true
    }

    private func supportsImages(on server: URL) -> Bool {
        model.machines.first { $0.id == server }?.info?.capabilities.contains(GitHub.imageUploadCapability) == true
    }
}

/// The repositories each server is configured for. A server without
/// GitHub, or older than the GitHub routes, has none.
@MainActor @Observable
final class GitHubCatalog {
    private(set) var found: [URL: [GitHub.Repository]] = [:]
    @ObservationIgnored private var checked: [URL: ContinuousClock.Instant] = [:]
    @ObservationIgnored private var generation = 0

    private struct Read: Sendable {
        let machine: URL
        let result: Result<[GitHub.Repository], Error>
    }

    func load(_ machines: [Machine]) async {
        generation += 1
        let mine = generation
        let active = Set(machines.map(\.id))
        found = found.filter { active.contains($0.key) }
        checked = checked.filter { active.contains($0.key) }
        await withTaskGroup(of: Read.self) { pending in
            for machine in machines where shouldCheck(machine.id) {
                let (id, client) = (machine.id, machine.client)
                pending.addTask {
                    let result: Result<[GitHub.Repository], Error>
                    do {
                        result = try await .success(client.githubConnection().repositories)
                    } catch {
                        result = .failure(error)
                    }
                    return Read(machine: id, result: result)
                }
            }
            for await read in pending {
                guard !Task.isCancelled, generation == mine else {
                    pending.cancelAll()
                    return
                }
                switch read.result {
                case let .success(repositories):
                    found[read.machine] = repositories
                    checked[read.machine] = .now
                case let .failure(error) where GitHub.Retained<GitHub.Page>.loses(error):
                    found[read.machine] = nil
                    checked[read.machine] = .now
                case .failure:
                    break
                }
            }
        }
    }

    private func shouldCheck(_ machine: URL) -> Bool {
        guard let time = checked[machine] else { return true }
        return time.duration(to: .now) >= .seconds(15)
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
                                VStack(alignment: .leading, spacing: Space.hair) {
                                    Text(repository.fullName)
                                    if machines.count > 1 {
                                        Text(machine.name).font(.footnote).foregroundStyle(Theme.inkDim)
                                    }
                                }
                            } icon: {
                                Image(systemName: "chevron.left.forwardslash.chevron.right")
                            }
                        }
                        .accessibilityIdentifier("github-repo-\(repository.name)")
                        .workItemInsets(top: Space.close, bottom: Space.close)
                        .listRowBackground(Color.clear)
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
    let warmPulls: Bool
    let supportsImages: Bool
    let splitRepositoryRead: Bool
    let open: (GitHubRoute) -> Void
    @State private var creating: NewItem?
    @State private var created: GitHubRoute?
    @State private var details = GitHub.Retained<GitHub.RepositoryInfo>()
    @State private var metadata = GitHub.Retained<GitHub.RepositoryInfo>()

    private var defaultBranch: String? {
        (splitRepositoryRead ? metadata : details).value?.viewer?.defaultBranch
    }

    private enum NewItem: String, Identifiable {
        case issue, pull

        var id: String {
            rawValue
        }

        var kind: GitHub.Kind {
            self == .issue ? .issue : .pull
        }
    }

    var body: some View {
        List {
            Section {
                NavigationLink(value: GitHubRoute.list(
                    server,
                    repository,
                    .issue,
                    defaultBranch: defaultBranch
                )) {
                    row("Issues", symbol: "smallcircle.filled.circle", count: details.value?.openIssues)
                }
                .accessibilityIdentifier("github-issues")
                .workItemInsets(top: Space.close, bottom: Space.close)
                NavigationLink(value: GitHubRoute.list(server, repository, .pull)) {
                    row("Pull Requests", symbol: "arrow.triangle.pull", count: details.value?.openPulls)
                }
                .accessibilityIdentifier("github-pulls")
                .workItemInsets(top: Space.close, bottom: Space.close)
            }
            .listRowBackground(Color.clear)
            Section {
                Button("New Issue", systemImage: "square.and.pencil") { creating = .issue }
                    .accessibilityIdentifier("github-new-issue")
                    .workItemInsets()
                Button("New Pull Request", systemImage: "arrow.triangle.pull") { creating = .pull }
                    .accessibilityIdentifier("github-new-pull")
                    .workItemInsets()
            }
            .listRowBackground(Color.clear)
        }
        .listStyle(.plain)
        .listSectionSpacing(Space.block)
        .scrollContentBackground(.hidden)
        .background { Theme.background.ignoresSafeArea() }
        .navigationTitle(repository.fullName)
        .navigationBarTitleDisplayMode(.inline)
        .task(id: splitRepositoryRead) { await reloadRepository() }
        .task(id: issues) { await client.prefetchGitHubOpen(issues) }
        .task(id: pulls) { await client.prefetchGitHubOpen(pulls) }
        .refreshable { await reloadRepository() }
        .sheet(item: $creating, onDismiss: openCreated) { item in
            WriteSheet(
                client: client, repository: repository,
                target: GitHub.DraftTarget(
                    server: server, repository: repository, purpose: "new-\(item.rawValue)",
                    kind: item == .issue ? nil : .pull
                ),
                defaultBranch: defaultBranch,
                supportsImages: supportsImages,
                completed: { status in
                    if let number = status.receipt?.number {
                        created = .item(server, repository, item.kind, number)
                    }
                },
                done: { _ in
                    Task {
                        await client.forgetGitHubOpen(item == .issue ? issues : pulls)
                        await loadCounts()
                    }
                }
            )
        }
    }

    private var issues: GitHub.ListQuery {
        GitHub.ListQuery(server: server, repository: repository, kind: .issue, state: "open")
    }

    private var pulls: GitHub.ListQuery {
        GitHub.ListQuery(server: server, repository: repository, kind: .pull, state: "open", warm: warmPulls)
    }

    private func openCreated() {
        if let created {
            self.created = nil
            open(created)
        }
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
        let result = await read(splitRepositoryRead ? .counts : nil)
        guard !Task.isCancelled else { return }
        details.apply(generation, result)
    }

    private func reloadRepository() async {
        async let counts: Void = loadCounts()
        if splitRepositoryRead {
            let generation = metadata.begin()
            let result = await read(.viewer)
            if !Task.isCancelled {
                metadata.apply(generation, result)
            }
        }
        await counts
    }

    private func read(_ view: GitHub.RepositoryView?) async -> Result<GitHub.RepositoryInfo, Error> {
        do {
            return try await .success(client.githubRepository(repository, view: view))
        } catch {
            return .failure(error)
        }
    }
}

/// A state as a small label: draft, open, closed and merged each look
/// their own.
struct StateChip: View {
    let state: String

    var body: some View {
        WorkItemStatus(title: state.capitalized, tint: color)
            .accessibilityIdentifier("state-\(state)")
    }

    private var color: Color {
        switch state {
        case "open": Theme.running
        case "merged": Theme.planMode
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
