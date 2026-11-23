import EvKit
import SwiftUI

/// The app's home: say what to do, and a session starts. Where it runs,
/// on what model, and with what permissions are quiet menus with good
/// defaults; nothing is created until Start.
struct NewSessionView: View {
    /// Set by a link that asked to dictate: the page listens at once.
    @Binding var speak: Bool
    let model: SessionsModel
    /// Where the page was opened from: its machine or project become the
    /// defaults.
    let scope: Scope
    /// The session that starts here grows out of the composer.
    let hero: Namespace.ID
    let open: (Started) -> Void
    let showSessions: () -> Void
    /// An input chosen where the page was opened from, such as a pull
    /// request's page.
    var preset: EvClient.Repository?

    @State private var text = ""
    /// nil picks the least busy machine when Start is tapped.
    @State private var machine: URL?
    @State private var place: Workplace = .ownFolder
    /// A project by name: ids belong to a server, resolved at Start.
    @State private var project: String?
    @State private var modelName = ""
    /// The provider of the model, when it is not the server's usual one.
    @State private var provider = ""
    @State private var effort = ""
    @State private var permissions = "full-access"
    @State private var catalog: Catalog?
    @State private var starting = false
    @State private var error: String?
    /// What the server does while it prepares a session from a repository.
    @State private var progress: String?
    /// A start from a repository whose outcome is not known yet: the next
    /// try of the same request resumes it, on its machine, under its id.
    @State private var attempt: Attempt?
    /// A session that finished starting after this page left the screen.
    @State private var waiting: Started?
    @State private var visible = false
    @State private var addingRepository = false
    /// Repositories started from before, one `url#branch` a line.
    @AppStorage("repositories") private var savedRepositories = ""
    @State private var started = 0
    static let composerID = "composer"
    @FocusState private var focused: Bool

    var body: some View {
        VStack(spacing: 6) {
            Spacer()
            // a calm empty state: one line to say, one line of where.
            Text("What would you like to do?")
                .font(.title3.weight(.semibold))
                .padding(.horizontal, 32)
            // where it will run, right under the question, and then the
            // words: the page is one thing to answer, read top to bottom,
            // held together in the middle of the screen. the session that
            // starts grows out of the card and takes it down to its place.
            chips
                .padding(.top, Space.block)
            composer
                .matchedTransitionSource(id: Self.composerID, in: hero)
                // the page centers its lines; what is typed starts at the edge.
                .multilineTextAlignment(.leading)
                .padding(.top, Space.close)
            if let progress {
                // the slow part of starting from a repository, said as it
                // happens: a fetch, or a copy from another machine.
                Text(progress)
                    .font(.footnote)
                    .foregroundStyle(.primary)
                    .shimmering()
                    .contentTransition(.opacity)
                    .transition(.opacity)
                    .accessibilityIdentifier("progress")
                    .padding(.horizontal, 32)
                    .padding(.top, Space.close)
            }
            if let waiting {
                // it finished while this page was not in view: opening it
                // then would have covered whatever was on screen.
                Button("Open the session that started") {
                    self.waiting = nil
                    text = ""
                    open(waiting)
                }
                .font(.footnote.weight(.semibold))
                .padding(.top, 4)
            }
            Spacer()
            if let error {
                Text(error)
                    .font(.footnote)
                    .foregroundStyle(Theme.failed)
                    .padding(.horizontal, 32)
                    .padding(.bottom, 8)
            }
        }
        .multilineTextAlignment(.center)
        .frame(maxWidth: .infinity)
        .background { Theme.background.ignoresSafeArea() }
        .sheet(isPresented: $addingRepository) {
            RepositorySheet { repository in
                remember(repository)
                place = .repositories(chosen + [repository])
            }
        }
        .animation(.smooth, value: progress)
        .onAppear { visible = true }
        .onDisappear { visible = false }
        // the model is the session's main setting, so it is the title, as
        // chat apps put it; effort and permissions live in the title's menu.
        // the system draws the chevron, scales the text, and speaks it.
        .navigationTitle(modelName.isEmpty ? "New Session" : modelName)
        .navigationSubtitle(subtitle)
        // for the audit's own test only: a control that is plainly wrong,
        // which the audit has to report.
        .overlay(alignment: .top) {
            if ProcessInfo.processInfo.environment["EV_AUDIT_BROKEN"] != nil {
                Button {} label: { Image(systemName: "circle").frame(width: 12, height: 12) }
                    .padding(.top, 120)
            }
        }
        .navigationBarTitleDisplayMode(.inline)
        .toolbarTitleMenu { settings }
        // one soft tap as the idea leaves the composer.
        .sensoryFeedback(.impact(flexibility: .soft, intensity: 0.6), trigger: started)
        .toolbar {
            if !model.attention.isEmpty {
                // a toolbar draws only the symbol, so the count is a badge.
                ToolbarItem(placement: .topBarTrailing) {
                    Button(needsYou(model.attention.count), systemImage: "hand.raised.fill", action: showSessions)
                        .badge(model.attention.count)
                        .tint(Theme.waiting)
                }
            }
        }
        // again once the machine's defaults arrive with the first poll.
        .task(id: "\(target?.id.absoluteString ?? "") \(target?.info?.defaults.model ?? "")") { await loadCatalog() }
        .onAppear {
            switch scope {
            case let .machine(url): machine = machine ?? url
            case let .project(name): project = project ?? name
            case .all: break
            }
            if let preset, chosen.isEmpty {
                place = .repositories([preset])
            }
            focused = true
        }
    }

    // MARK: settings

    /// The title's menu: the model inline, effort and permissions beneath.
    @ViewBuilder
    private var settings: some View {
        Picker("Model", selection: $modelName) {
            ForEach(usual?.models ?? catalog?.models ?? [modelName], id: \.self) { Text($0).tag($0) }
        }
        .onChange(of: modelName) { _, name in settle(name) }
        // the other providers the server knows, each a menu of its models.
        ForEach(others) { other in
            Picker(other.name, selection: $modelName) {
                ForEach(other.models, id: \.self) { Text($0).tag($0) }
            }
            .pickerStyle(.menu)
        }
        Picker("Effort", selection: $effort) {
            ForEach(efforts, id: \.self) { Text($0.capitalized).tag($0) }
        }
        .pickerStyle(.menu)
        Picker("Permissions", selection: $permissions) {
            Text("Full access").tag("full-access")
            Text("Ask before acting").tag("ask")
            Text("Read only").tag("read-only")
        }
        .pickerStyle(.menu)
    }

    /// Under the model's name: the effort, and the permissions when they
    /// are not the usual ones. A choice made in the menu has to show
    /// somewhere: a session that will ask before each act, or may only
    /// read, should not look like one with full access.
    private var subtitle: String {
        let parts = [
            effort.isEmpty ? nil : "\(effort.capitalized) effort",
            permissions == "ask" ? "Asks before acting" : permissions == "read-only" ? "Read only" : nil,
        ]
        return parts.compactMap(\.self).joined(separator: " · ")
    }

    /// Where it runs, as small neutral capsules above the composer: the
    /// machine, the project, and the folder, each a menu.
    /// Centered under the question; a second line when they do not fit
    /// on one, so every choice is in view. Nothing is chosen for the
    /// person: each starts at its neutral answer.
    private var chips: some View {
        // each pill's touch region stands 6pt past its capsule: the lines
        // are drawn 8pt apart, close to what separates two pills in a line.
        Flow(spacing: 6, lineSpacing: -4) {
            Menu {
                Picker("Machine", selection: $machine) {
                    Text("Least busy").tag(URL?.none)
                    ForEach(Array(model.machines.enumerated()), id: \.element.id) { i, m in
                        Text(model.label(i)).tag(Optional(m.id))
                    }
                }
            } label: {
                chip(machine == nil ? "Any machine" : name(of: machine), symbol: "desktopcomputer")
            }
            Menu {
                Picker("Project", selection: $project) {
                    Text("No project").tag(String?.none)
                    ForEach(model.projectNamesAcross, id: \.self) { Text($0).tag(Optional($0)) }
                }
            } label: {
                chip(project ?? "No project", symbol: Library.projectSymbol)
            }
            // a folder on the machine and a repository are two ways to
            // say where: a pill each. a repository gives the session a
            // checkout of its own, so with one chosen there is no folder
            // to pick.
            if chosen.isEmpty {
                Menu {
                    Picker("Folder", selection: $place) {
                        Text("Own folder").tag(Workplace.ownFolder)
                        ForEach(shortcuts, id: \.path) { d in
                            Text(folderLabel(d)).tag(Workplace.directory(d.path))
                        }
                    }
                } label: {
                    chip(placeName, symbol: "folder")
                }
                .transition(.opacity.combined(with: .scale(scale: 0.9)))
            }
            Menu {
                // several can be chosen: each is a checkout of its own.
                ForEach(repositories, id: \.self) { r in
                    Toggle(r.label, isOn: picked(r))
                }
                Button("Add Repository…", systemImage: "plus") { addingRepository = true }
            } label: {
                chip(repositoryTitle, symbol: "arrow.triangle.branch")
            }
            .menuActionDismissBehavior(.disabled)
        }
        .padding(.horizontal, 16)
        // menus take the accent; context stays neutral, the accent is send's.
        .tint(.primary)
    }

    private func chip(_ title: String, symbol: String) -> some View {
        HStack(spacing: 5) {
            Image(systemName: symbol)
                .font(.caption.weight(.medium))
                .foregroundStyle(Theme.inkDim)
            Text(title)
                .lineLimit(1)
            Image(systemName: "chevron.down")
                .font(.caption2.weight(.semibold))
                .foregroundStyle(Theme.faint)
        }
        .font(.footnote)
        .foregroundStyle(.primary)
        .padding(.horizontal, 10)
        .padding(.vertical, 7)
        .background(Theme.fillStrong, in: .capsule)
        // the capsule stays small; the touch region is the 44pt a finger needs.
        .frame(minHeight: 44)
        .contentShape(.rect)
    }

    // MARK: composer

    private var canStart: Bool {
        !starting && !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && target != nil
    }

    // MARK: choices

    /// The chosen machine, or the least busy one that answers: fewest
    /// sessions at work, then the lowest load.
    private var target: Machine? {
        if let machine, let chosen = model.machines.first(where: { $0.id == machine }) {
            return chosen
        }
        return model.machines.filter { $0.error == nil }.min { a, b in
            let (x, y) = (a.running + a.waiting, b.running + b.waiting)
            return x != y ? x < y : (a.info?.host?.cpuPressure ?? 1) < (b.info?.host?.cpuPressure ?? 1)
        }
    }

    private func name(of url: URL?) -> String {
        guard let i = model.machines.firstIndex(where: { $0.id == url }) else { return "a machine" }
        return model.label(i)
    }

    /// Recent checkouts on the machine the session would run on.
    private var shortcuts: [Directory] {
        model.recentDirectories.filter { $0.server == target?.id }
    }

    private var repositories: [EvClient.Repository] {
        savedRepositories.split(separator: "\n").compactMap { line in
            let parts = line.split(separator: "#", maxSplits: 1).map(String.init)
            return parts.count == 2 ? EvClient.Repository(url: parts[0], branch: parts[1]) : nil
        }
    }

    private func remember(_ repository: EvClient.Repository) {
        // a pull request is one task's input, not a place to come back to.
        guard repository.pullRequest == nil else { return }
        let others = repositories.filter { $0 != repository }
        savedRepositories = ([repository] + others).prefix(8)
            .map { "\($0.url)#\($0.branch)" }.joined(separator: "\n")
    }

    /// The provider the server uses when none is named, and the rest.
    private var usual: Catalog.Provider? {
        catalog?.providers.first { $0.name == target?.info?.defaults.provider }
    }

    private var others: [Catalog.Provider] {
        (catalog?.providers ?? []).filter { $0.name != usual?.name && !$0.models.isEmpty }
    }

    /// The efforts the chosen model can run at.
    private var efforts: [String] {
        let chosen = catalog?.providers.first { $0.name == (provider.isEmpty ? usual?.name : provider) }
        return chosen?.efforts(for: modelName) ?? catalog?.efforts ?? [effort]
    }

    /// After a model is chosen: whose it is, and an effort it can run at.
    /// The usual provider's models come first, so a name two providers
    /// share means the usual one's.
    private func settle(_ name: String) {
        let owner = usual?.models.contains(name) == true ? usual : others.first { $0.models.contains(name) }
        provider = owner?.name == usual?.name ? "" : owner?.name ?? ""
        if let owner, !owner.accepts(effort, for: name) {
            let offered = owner.efforts(for: name)
            effort = offered.contains("medium") ? "medium" : offered.first ?? ""
        }
    }

    private func loadCatalog() async {
        guard let target else { return }
        catalog = try? await target.client.catalog()
        let defaults = target.info?.defaults
        let known = catalog?.providers.contains { $0.models.contains(modelName) } ?? catalog?.models.contains(modelName)
        if modelName.isEmpty || known == false {
            modelName = defaults?.model ?? catalog?.models.first ?? ""
        }
        if effort.isEmpty {
            effort = defaults?.effort ?? "medium"
        }
    }

    private func start() async {
        guard let target else { return }
        let message = text.trimmingCharacters(in: .whitespacesAndNewlines)
        starting = true
        error = nil
        defer {
            starting = false
            progress = nil
        }
        do {
            let projectID = project.flatMap { name in model.projects(on: target.id).first { $0.name == name }?.id }
            let (session, machine) = try await create(on: target, project: projectID)
            // the session sends its first message itself, shown at once and
            // retried under one id like any other. the list catches up
            // when it is next in view: a refresh now would redraw it
            // beneath the transition.
            let started = Started(ref: SessionRef(server: machine, id: session.id), message: message)
            guard visible else {
                // this page no longer owns the screen; it offers the
                // session when it is next in view.
                waiting = started
                return
            }
            self.started += 1
            open(started)
            text = ""
        } catch {
            self.error = error.localizedDescription
        }
    }
}

private extension NewSessionView {
    var composer: some View {
        ComposerCard(
            placeholder: (Dictation.shared.owner != nil) ? "Listening" : "Describe the task",
            text: $text, focused: $focused
        ) {
            EmptyView()
        } speaking: {
            DictationButton(text: $text, begin: $speak) { error = $0 }
        } action: {
            // with nothing to start it is plainly not ready; the accent
            // arrives with the text.
            ComposerAction(
                title: "Start", symbol: "arrow.up", look: starting ? .busy : canStart ? .ready : .idle
            ) {
                Task { await start() }
            }
        }
        .submitLabel(.send)
        // the same inset as the chips, so their leading edges line up.
        .padding(.horizontal, Space.card)
    }

    /// Creates the session and says which machine it is on.
    func create(on target: Machine, project: String?) async throws -> (SessionInfo, URL) {
        let place: EvClient.Place
        switch self.place {
        case .ownFolder: place = .ownFolder
        case let .directory(path): place = .directory(path)
        case let .repositories(repositories):
            return try await create(from: repositories, on: target, project: project)
        }
        let session = try await target.client.createSession(
            place: place, project: project, permissions: permissions,
            provider: provider, model: modelName, effort: effort
        )
        return (session, target.id)
    }

    /// Starts from a repository. A stream that ends without its last frame
    /// leaves the outcome unknown: the server may hold the session already.
    /// So a try of the same request goes to the same machine under the same
    /// id, which the server resumes, even if another machine is now the
    /// least busy; only a different request starts another session.
    func create(
        from repositories: [EvClient.Repository], on target: Machine, project: String?
    ) async throws -> (SessionInfo, URL) {
        let attempt = Attempt.next(
            after: attempt, repositories: repositories, project: project, chosen: machine, target: target.id
        )
        guard let client = model.client(for: attempt.machine) else {
            throw URLError(.cannotFindHost)
        }
        self.attempt = attempt
        // the server tells each slow step; the last frame is the session.
        let steps = client.createSession(
            id: attempt.id, from: repositories, project: project,
            permissions: permissions, provider: provider, model: modelName, effort: effort
        )
        for try await step in steps {
            switch step {
            case let .progress(message): progress = message
            case let .created(session):
                self.attempt = nil
                return (session, attempt.machine)
            }
        }
        // the stream throws when it ends without a session.
        throw URLError(.badServerResponse)
    }
}

/// A start from a repository that may or may not have reached the server.
struct Attempt: Equatable {
    var machine: URL
    var id: String
    var repositories: [EvClient.Repository]
    var project: String?

    /// The attempt a start makes: the last one again when it asks for the
    /// same thing, so a session the server already made is resumed and not
    /// made twice. `chosen` is the machine the person picked, nil for any;
    /// `target` is the machine a new attempt would go to, which for "any
    /// machine" changes as machines get busy.
    static func next(
        after last: Attempt?, repositories: [EvClient.Repository], project: String?, chosen: URL?, target: URL
    ) -> Attempt {
        if let last, last.repositories == repositories, last.project == project,
           chosen == nil || chosen == last.machine
        {
            return last
        }
        return Attempt(machine: target, id: EvID.make(), repositories: repositories, project: project)
    }
}

/// Where a new session works.
enum Workplace: Hashable {
    /// A folder of its own that the server makes.
    case ownFolder
    /// A directory already on the machine.
    case directory(String)
    /// Checkouts of repositories, side by side in a volume of the
    /// session's own; never empty.
    case repositories([EvClient.Repository])
}

/// How the place a session starts in is named and chosen.
private extension NewSessionView {
    var placeName: String {
        switch place {
        case .ownFolder, .repositories: "Own folder"
        case let .directory(path): URL(fileURLWithPath: path).lastPathComponent
        }
    }

    /// The repositories the session starts from; none for a folder.
    var chosen: [EvClient.Repository] {
        if case let .repositories(all) = place {
            return all
        }
        return []
    }

    /// Whether `repository` is one of them: a session can start from several.
    func picked(_ repository: EvClient.Repository) -> Binding<Bool> {
        Binding {
            chosen.contains(repository)
        } set: { on in
            let all = on ? chosen + [repository] : chosen.filter { $0 != repository }
            withAnimation(.snappy) { place = all.isEmpty ? .ownFolder : .repositories(all) }
        }
    }

    /// The repository pill's words: what is chosen, or what it is for.
    var repositoryTitle: String {
        guard let first = chosen.first else { return "Repository" }
        return chosen.count == 1 ? first.label : "\(first.name) + \(chosen.count - 1)"
    }

    /// A folder by its name; with the folder it is in when two share one.
    func folderLabel(_ directory: Directory) -> String {
        guard shortcuts.count(where: { $0.name == directory.name }) > 1 else { return directory.name }
        let parent = URL(fileURLWithPath: directory.path).deletingLastPathComponent().lastPathComponent
        return parent.isEmpty ? directory.name : "\(parent)/\(directory.name)"
    }
}
