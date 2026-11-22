import EvKit
import SwiftUI

/// The app's home: say what to do, and a session starts. Where it runs,
/// on what model, and with what permissions are quiet menus with good
/// defaults; nothing is created until Start.
struct NewSessionView: View {
    let model: SessionsModel
    /// Where the page was opened from: its machine or project become the
    /// defaults.
    let scope: Scope
    /// The session that starts here grows out of the composer.
    let hero: Namespace.ID
    let open: (Started) -> Void
    let showSessions: () -> Void

    @State private var text = ""
    /// nil picks the least busy machine when Start is tapped.
    @State private var machine: URL?
    @State private var place: Workplace = .ownFolder
    /// A project by name: ids belong to a server, resolved at Start.
    @State private var project: String?
    @State private var modelName = ""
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
    /// The repository the last session started from, as `url#branch`;
    /// empty when it started somewhere else.
    @AppStorage("repository.last") private var lastRepository = ""
    @State private var started = 0
    static let composerID = "composer"
    @FocusState private var focused: Bool

    var body: some View {
        VStack(spacing: 6) {
            Spacer()
            // a calm empty state: one line to say, one line of where.
            Text("What would you like to do?")
                .font(.title3.weight(.semibold))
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
                    .padding(.bottom, 8)
            }
        }
        .multilineTextAlignment(.center)
        .padding(.horizontal, 32)
        .frame(maxWidth: .infinity)
        .background(Theme.background)
        .safeAreaBar(edge: .bottom) {
            // the chips' touch region reaches 6pt past the capsule, so less
            // spacing keeps the drawn gap at 10pt.
            VStack(spacing: 4) {
                chips
                composer
                    .matchedTransitionSource(id: Self.composerID, in: hero)
            }
        }
        .sheet(isPresented: $addingRepository) {
            RepositorySheet { repository in
                remember(repository)
                place = .repository(repository)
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
            // where the person last worked, if that repository is still
            // kept: someone on one repository all day picks it once.
            if place == .ownFolder,
               let last = repositories.first(where: { lastRepository == "\($0.url)#\($0.branch)" })
            {
                place = .repository(last)
            }
            focused = true
        }
    }

    // MARK: settings

    /// The title's menu: the model inline, effort and permissions beneath.
    @ViewBuilder
    private var settings: some View {
        Picker("Model", selection: $modelName) {
            ForEach(catalog?.models ?? [modelName], id: \.self) { Text($0).tag($0) }
        }
        Picker("Effort", selection: $effort) {
            ForEach(catalog?.efforts ?? [effort], id: \.self) { Text($0.capitalized).tag($0) }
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
    private var chips: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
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
                Menu {
                    Picker("Folder", selection: $place) {
                        Text("Own folder").tag(Workplace.ownFolder)
                        ForEach(shortcuts, id: \.path) { d in
                            Text(d.name).tag(Workplace.directory(d.path))
                        }
                    }
                    // a repository gives the session a checkout of its own,
                    // on any machine: nothing has to be there beforehand.
                    Section("Repository") {
                        Picker("Repository", selection: $place) {
                            ForEach(repositories, id: \.self) { r in
                                Text("\(r.name) · \(r.branch)").tag(Workplace.repository(r))
                            }
                        }
                        Button("Add Repository…", systemImage: "plus") { addingRepository = true }
                    }
                } label: {
                    chip(placeName, symbol: placeSymbol)
                }
            }
            .padding(.horizontal, 16)
        }
        .scrollClipDisabled()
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

    private var placeName: String {
        switch place {
        case .ownFolder: "Own folder"
        case let .directory(path): URL(fileURLWithPath: path).lastPathComponent
        case let .repository(r): r.name
        }
    }

    private var placeSymbol: String {
        if case .repository = place {
            return "arrow.triangle.branch"
        }
        return "folder"
    }

    private var repositories: [EvClient.Repository] {
        savedRepositories.split(separator: "\n").compactMap { line in
            let parts = line.split(separator: "#", maxSplits: 1).map(String.init)
            return parts.count == 2 ? EvClient.Repository(url: parts[0], branch: parts[1]) : nil
        }
    }

    private func remember(_ repository: EvClient.Repository) {
        let others = repositories.filter { $0 != repository }
        savedRepositories = ([repository] + others).prefix(8)
            .map { "\($0.url)#\($0.branch)" }.joined(separator: "\n")
    }

    private func loadCatalog() async {
        guard let target else { return }
        catalog = try? await target.client.catalog()
        let defaults = target.info?.defaults
        if modelName.isEmpty || !(catalog?.models.contains(modelName) ?? true) {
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
            if case let .repository(repository) = place {
                lastRepository = "\(repository.url)#\(repository.branch)"
            } else {
                lastRepository = ""
            }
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
        HStack(alignment: .bottom, spacing: 10) {
            TextField((Dictation.shared.owner != nil) ? "Listening" : "Describe the task", text: $text, axis: .vertical)
                .lineLimit(1 ... 8)
                .focused($focused)
                .submitLabel(.send)
                .accessibilityIdentifier("composer")
                .padding(.leading, 16)
                // room for the microphone, which stays in the field: what is
                // said is added to what is typed.
                .padding(.trailing, 44)
                .padding(.vertical, 12)
                .frame(minHeight: 44)
                .overlay(alignment: .bottomTrailing) {
                    DictationButton(text: $text) { error = $0 }
                }
                .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
            Button {
                Task { await start() }
            } label: {
                Group {
                    if starting {
                        ProgressView().tint(Theme.onAccent)
                    } else {
                        Image(systemName: "arrow.up")
                            .font(Theme.circleGlyph)
                            .foregroundStyle(canStart ? AnyShapeStyle(Theme.onAccent) : AnyShapeStyle(Theme.faint))
                    }
                }
                .frame(width: 44, height: 44)
            }
            // with nothing to start it is plain glass with a faint arrow, as
            // the system dims a control; the accent arrives with the text.
            .glassEffect(canStart || starting ? .regular.tint(.accentColor).interactive() : .regular, in: .circle)
            .disabled(!canStart)
            .accessibilityLabel("Start")
        }
        // the same inset as the chips, so their leading edges line up.
        .padding(.horizontal, 16)
        .padding(.bottom, 8)
    }

    /// Creates the session and says which machine it is on.
    func create(on target: Machine, project: String?) async throws -> (SessionInfo, URL) {
        let place: EvClient.Place
        switch self.place {
        case .ownFolder: place = .ownFolder
        case let .directory(path): place = .directory(path)
        case let .repository(repository):
            return try await create(from: repository, on: target, project: project)
        }
        let session = try await target.client.createSession(
            place: place, project: project, permissions: permissions, model: modelName, effort: effort
        )
        return (session, target.id)
    }

    /// Starts from a repository. A stream that ends without its last frame
    /// leaves the outcome unknown: the server may hold the session already.
    /// So a try of the same request goes to the same machine under the same
    /// id, which the server resumes, even if another machine is now the
    /// least busy; only a different request starts another session.
    func create(
        from repository: EvClient.Repository, on target: Machine, project: String?
    ) async throws -> (SessionInfo, URL) {
        let attempt = Attempt.next(
            after: attempt, repository: repository, project: project, chosen: machine, target: target.id
        )
        guard let client = model.client(for: attempt.machine) else {
            throw URLError(.cannotFindHost)
        }
        self.attempt = attempt
        // the server tells each slow step; the last frame is the session.
        let steps = client.createSession(
            id: attempt.id, from: repository, project: project,
            permissions: permissions, model: modelName, effort: effort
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
    var repository: EvClient.Repository
    var project: String?

    /// The attempt a start makes: the last one again when it asks for the
    /// same thing, so a session the server already made is resumed and not
    /// made twice. `chosen` is the machine the person picked, nil for any;
    /// `target` is the machine a new attempt would go to, which for "any
    /// machine" changes as machines get busy.
    static func next(
        after last: Attempt?, repository: EvClient.Repository, project: String?, chosen: URL?, target: URL
    ) -> Attempt {
        if let last, last.repository == repository, last.project == project, chosen == nil || chosen == last.machine {
            return last
        }
        return Attempt(machine: target, id: EvID.make(), repository: repository, project: project)
    }
}

/// Where a new session works.
enum Workplace: Hashable {
    /// A folder of its own that the server makes.
    case ownFolder
    /// A directory already on the machine.
    case directory(String)
    /// A checkout of a repository, in a volume of the session's own.
    case repository(EvClient.Repository)
}

/// Names a repository to start sessions from.
private struct RepositorySheet: View {
    let add: (EvClient.Repository) -> Void
    @State private var url = ""
    @State private var branch = "main"
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("github.com/owner/name", text: $url)
                        .keyboardType(.URL)
                        .textContentType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("repository-url")
                    TextField("Branch", text: $branch)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("repository-branch")
                } footer: {
                    Text(
                        "Each session gets its own checkout of the branch. The machine needs access to the repository."
                    )
                }
                .listRowBackground(Theme.raised)
            }
            .paper()
            .navigationTitle("Add Repository")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Add") {
                        add(EvClient.Repository(url: endpoint, branch: branch.trimmingCharacters(in: .whitespaces)))
                        dismiss()
                    }
                    .disabled(endpoint.isEmpty || branch.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
        }
        .presentationDetents([.medium])
    }

    /// The address as the server takes it: `owner/name` and bare hosts
    /// become HTTPS URLs; SSH forms pass as written.
    private var endpoint: String {
        let raw = url.trimmingCharacters(in: .whitespacesAndNewlines)
        if raw.isEmpty || raw.contains("://") || raw.hasPrefix("git@") {
            return raw
        }
        let path = raw.split(separator: "/").count == 2 ? "github.com/\(raw)" : raw
        return "https://\(path)"
    }
}
