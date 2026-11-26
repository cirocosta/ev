import EvKit
import SwiftUI

/// The app's home: say what to do, and a session starts. Where it runs,
/// on what model, and with what permissions are quiet menus with good
/// defaults; nothing is created until Start.
struct NewSessionView: View {
    /// Set by a link that asked to dictate or for live voice: the page
    /// listens at once, or starts a session to talk to.
    @Binding var opening: Launch.Opening
    let model: SessionsModel
    /// Where the page was opened from: its machine or project become the
    /// defaults.
    let scope: Scope
    let open: (Started) -> Void
    let showSessions: () -> Void
    /// An input chosen where the page was opened from, such as a pull
    /// request's page.
    var preset: EvClient.Repository?

    @State private var field = DraftField() // text and revision, edited as one.
    private var text: String {
        field.text
    }

    /// nil picks the least busy machine when Start is tapped.
    @State private var machine: URL?
    @State private var place: Workplace = .ownFolder
    /// A project by name: ids belong to a server, resolved at Start.
    @State private var project: String?
    /// The model by its provider, and its effort: one choice. A name alone
    /// does not say whose model it is when two providers share it.
    @State private var selection = ModelSelection(choice: ModelChoice(provider: "", model: ""), effort: "")
    @State private var permissions = "full-access"
    @State private var catalog: Catalog?
    /// The machine `catalog` was read from: the choice is checked against
    /// the catalog of the machine the session goes to, and no other.
    @State private var catalogOf: URL?
    @State private var starting = false
    @State private var error: String?
    /// What the server does while it prepares a session from a repository.
    @State private var progress: String?
    /// A start from a repository whose outcome is not known yet: the next
    /// try of the same request resumes it, on its machine, under its id.
    @State private var attempt: Attempt?
    /// A session that finished starting after this page left the screen.
    @State private var waiting: Started?
    @State private var waitingDraft: Draft? // nil for a voice start.
    @State private var showing = Showing()
    @State private var addingRepository = false
    /// Repositories started from before, one `url#branch` a line.
    @AppStorage("repositories") private var savedRepositories = ""
    @State private var started = 0
    @FocusState private var focused: Bool

    var body: some View {
        // one screen while it fits; past that, at large text or over a
        // keyboard, it scrolls, and the field keeps its focus (#1542).
        GeometryReader { page in
            ScrollView {
                VStack(spacing: 6) {
                    Spacer()
                    // a calm empty state: one line to say, one line of where.
                    Text("What would you like to do?")
                        .font(.title3.weight(.semibold))
                        .padding(.horizontal, 32)
                    // where it will run, right under the question, and then the
                    // words: the page is one thing to answer, read top to bottom,
                    // held together in the middle of the screen.
                    chips
                        .padding(.top, Space.block)
                    composer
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
                            // paired again since: nothing opens, and the draft stays.
                            let current = model.client(for: waiting.ref.server)?.endpoint
                            guard let opened = waiting.reopened(current: current) else {
                                return error = StartPairing.replaced
                            }
                            _ = field.consume(waitingDraft)
                            waitingDraft = nil
                            open(opened)
                        }
                        .font(.footnote.weight(.semibold))
                        .frame(minHeight: 44)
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
                .frame(maxWidth: .infinity, minHeight: page.size.height)
                // a tap on the page's empty paper puts the keyboard away.
                .background { Color.clear.contentShape(.rect).onTapGesture { focused = false } }
            }
            .scrollBounceBehavior(.basedOnSize)
            .scrollDismissesKeyboard(.interactively)
            .accessibilityIdentifier("new-session-page")
        }
        .background { Theme.background.ignoresSafeArea() }
        .sheet(isPresented: $addingRepository) {
            RepositorySheet { repository in
                remember(repository)
                place = .repositories(chosen + [repository])
            }
        }
        .animation(.smooth, value: progress)
        .onAppear { showing.appear() }
        .onDisappear { showing.disappear() }
        .modifier(LiveEntry(
            request: liveRequest, machine: target.map { name(of: $0.id) }, opening: $opening, error: $error
        ) { await start(live: true) })
        // the model is the session's main setting, so it is the title, as
        // chat apps put it; effort and permissions live in the title's menu.
        // the system draws the chevron, scales the text, and speaks it.
        .navigationTitle(selection.choice.model.isEmpty ? "New Session" : selection.choice.model)
        .navigationSubtitle(subtitle)
        .modifier(BrokenControls())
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
        .onChange(of: model.machines.map(\.id)) { machine = model.present(machine) }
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

    /// Under the model's name: the effort, and the permissions when they
    /// are not the usual ones. A choice made in the menu has to show
    /// somewhere: a session that will ask before each act, or may only
    /// read, should not look like one with full access.
    private var subtitle: String {
        let effort = selection.effort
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
                Chip(model.present(machine).map(name(of:)) ?? "Least busy", symbol: "desktopcomputer")
            }
            Menu {
                Picker("Project", selection: $project) {
                    Text("No project").tag(String?.none)
                    ForEach(model.projectNamesAcross, id: \.self) { Text($0).tag(Optional($0)) }
                }
            } label: {
                Chip(project ?? "No project", symbol: Library.projectSymbol)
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
                            Text(d.label(among: shortcuts)).tag(Workplace.directory(d.path))
                        }
                    }
                } label: {
                    Chip(placeName, symbol: "folder")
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
                Chip(place.repositoryTitle, symbol: "arrow.triangle.branch")
            }
            .menuActionDismissBehavior(.disabled)
        }
        .padding(.horizontal, 16)
        // menus take the accent; context stays neutral, the accent is send's.
        .tint(.primary)
    }

    // MARK: composer

    private var canStart: Bool {
        !starting && target != nil && (resumes || !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
    }

    /// A kept text attempt the page still asks for: Start resumes it, with
    /// its own words.
    private var resumes: Bool {
        attempt?.prompt != nil && attempt?.matches(place: place, project: project, live: false, chosen: machine) == true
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
        model.machines.firstIndex { $0.id == url }.map(model.label) ?? "a machine"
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

    /// `live` starts a session to talk to: it has no first message, and
    /// what is typed stays here. either way the session is made by
    /// `create`, with the choice checked where it goes.
    private func start(live: Bool = false) async {
        // a new start needs words, unless it speaks; a resume has its own.
        guard let target, !starting, live || canStart else { return }
        // typing goes on while the session is made: only this draft is its.
        let draft = live ? nil : field.draft
        let asked = showing.current
        starting = true
        error = nil
        defer {
            starting = false
            progress = nil
        }
        do {
            let (session, done) = try await create(on: target, live: live, draft: draft)
            let (machine, sent) = (done.machine, done.prompt)
            let message = sent?.text.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            // the session sends its first message itself, shown at once and
            // retried under one id like any other. the list catches up
            // when it is next in view: a refresh now would redraw it
            // beneath the transition.
            let ref = SessionRef(server: machine, id: session.id)
            // the pairing it was sent on, or nothing: the draft stays.
            let current = { model.client(for: machine)?.endpoint }
            guard let written = await StartPairing.keep(message, for: ref, after: done, current: current),
                  let landed = Started(ref: ref, message: message, input: written.id, live: live)
                      .landing(after: done, current: current())
            else { return error = StartPairing.replaced }
            guard showing.isOn(asked) else {
                // this page no longer owns the screen, or left it and
                // came back since the tap; it offers the session when it
                // is in view. without its room: a microphone opens for a
                // tap made in front of it.
                waiting = Started(ref: ref, message: message, input: written.id, pairing: landed.pairing)
                waitingDraft = written.kept ? sent : nil
                return
            }
            started += 1
            if written.kept {
                _ = field.consume(sent)
            }
            open(landed)
        } catch {
            self.error = ErrorText(error)?.summary ?? error.localizedDescription
        }
    }
}

private extension NewSessionView {
    var composer: some View {
        ComposerCard(
            placeholder: (Dictation.shared.owner != nil) ? "Listening" : "Describe the task",
            text: edits, focused: $focused
        ) {
            EmptyView()
        } speaking: {
            // first of the group, so that nothing else moves when it
            // steps aside for typed words.
            if liveOffer != .absent {
                LiveVoiceButton(enabled: liveOffer == .ready) {
                    Task { await start(live: true) }
                }
                .transition(.opacity)
            }
            DictationButton(text: edits, begin: $opening.dictates) { error = $0 }
        } action: {
            // with nothing to start it is plainly not ready; the accent
            // arrives with the text.
            ComposerAction(
                title: resumes ? "Resume" : "Start", symbol: "arrow.up",
                look: starting ? .busy : canStart ? .ready : .idle
            ) {
                Task { await start() }
            }
        }
        .submitLabel(.send)
        // the same inset as the chips, so their leading edges line up.
        .padding(.horizontal, Space.card)
    }

    var edits: Binding<String> {
        Binding(get: { field.text }, set: { field.edit($0) })
    }

    /// Whether a conversation by voice can begin here (see `LiveRoom.offer`).
    var liveOffer: LiveRoom.Offer {
        LiveRoom.offer(
            capabilities: roomCapabilities, draft: text, busy: starting || Dictation.shared.owner != nil
        )
    }

    /// What the machine the session would run on can do; nil until it
    /// has said.
    var roomCapabilities: [String]? {
        SessionView.demoRoom ? [LiveRoom.capability] : target?.info?.capabilities
    }

    /// A link's request for a room, while this page is in view to answer
    /// it (see `LiveEntry`). It waits for the machine's catalog as well:
    /// the start checks the choice against it, and would refuse without.
    var liveRequest: LiveRoom.Request? {
        guard opening == .live, showing.visible else { return nil }
        let request = LiveRoom.request(
            capabilities: roomCapabilities, unreachable: target == nil || target?.error != nil
        )
        return request == .starts && catalogOf != target?.id ? .waits : request
    }

    /// Creates the session under an attempt a lost reply leaves to resume.
    func create(on target: Machine, live: Bool, draft: Draft?) async throws -> (SessionInfo, Attempt) {
        let now = StartSettings(selection, usual: usualName)
        var attempt = Attempt.next(
            after: attempt, place: place, project: project, live: live, chosen: machine, target: target.id
        )
        if attempt.settings == nil {
            _ = try checked(on: target)
        } // a new request: checked where it goes.
        let projectID = project.flatMap { name in model.projects(on: attempt.machine).first { $0.name == name }?.id }
        guard attempt.confirms(now, projectID: projectID, permissions: permissions, prompt: draft) else {
            self.attempt = attempt // the menu moved on since it was sent: said once.
            throw StartRefusal(
                "A start here may already be under way, on \(attempt.sentAs). "
                    + "Start again to resume it as it was."
            )
        }
        guard let client = attempt.client(in: model) else {
            // paired again since it was sent: its tries were the old pairing's.
            self.attempt = nil
            if model.client(for: attempt.machine) == nil {
                throw URLError(.cannotFindHost)
            }
            throw StartRefusal(StartPairing.replaced)
        }
        attempt.pairing = client.endpoint
        self.attempt = attempt
        do {
            let session = try await send(on: client, attempt)
            self.attempt = nil
            return (session, attempt)
        } catch {
            let finished = await attempt.settle(after: error) { _ = try await client.session($0) }
            self.attempt = finished ? nil : attempt
            throw error
        }
    }

    /// One try of the start's request; from repositories, step by step.
    func send(on client: EvClient, _ attempt: Attempt) async throws -> SessionInfo {
        let (id, project, permissions) = (attempt.id, attempt.projectID, attempt.permissions)
        let settings = attempt.settings ?? StartSettings(selection, usual: usualName)
        let place: EvClient.Place
        switch attempt.place {
        case .ownFolder: place = .ownFolder
        case let .directory(path): place = .directory(path)
        case let .repositories(repositories):
            let steps = client.createSession(
                id: id, from: repositories, project: project, permissions: permissions,
                provider: settings.provider, model: settings.model, effort: settings.effort
            )
            for try await step in steps {
                switch step {
                case let .progress(message): progress = message
                case let .created(session): return session
                }
            }
            // the stream throws when it ends without a session.
            throw URLError(.badServerResponse)
        }
        return try await client.createSession(
            id: id, place: place, project: project, permissions: permissions,
            provider: settings.provider, model: settings.model, effort: settings.effort
        )
    }
}

/// What the session runs on: a model by its provider, and its effort.
private extension NewSessionView {
    /// The title's menu: the model inline, effort and permissions beneath.
    /// Each row is a provider's model, so a name two providers share is
    /// two rows, and the tap says which.
    @ViewBuilder
    var settings: some View {
        Picker("Model", selection: pick) {
            ForEach(usual?.models ?? catalog?.models ?? [selection.choice.model], id: \.self) {
                Text($0).tag(ModelChoice(provider: usualName, model: $0))
            }
        }
        // the other providers the server knows, each a menu of its models.
        ForEach(others) { other in
            Picker(other.name, selection: pick) {
                ForEach(other.models, id: \.self) { Text($0).tag(ModelChoice(provider: other.name, model: $0)) }
            }
            .pickerStyle(.menu)
        }
        Picker("Effort", selection: $selection.effort) {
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

    /// A pick by hand: that provider's model, at an effort it runs at.
    var pick: Binding<ModelChoice> {
        Binding {
            selection.choice
        } set: { choice in
            selection.choice = choice
            selection.deliberate = true
            if let catalog {
                selection.effort = catalog.effort(keeping: selection.effort, for: choice)
            }
        }
    }

    /// The provider the server uses when none is named, and the rest.
    var usualName: String {
        target?.info?.defaults.provider ?? ""
    }

    var usual: Catalog.Provider? {
        catalog?.providers.first { $0.name == usualName }
    }

    var others: [Catalog.Provider] {
        (catalog?.providers ?? []).filter { $0.name != usual?.name && !$0.models.isEmpty }
    }

    /// The efforts the chosen model can run at, on its own provider.
    var efforts: [String] {
        let offered = catalog?.efforts(for: selection.choice) ?? []
        return offered.isEmpty ? [selection.effort] : offered
    }

    func loadCatalog() async {
        guard let target else { return }
        let loaded = try? await target.client.catalog()
        // only the answer of the machine the session would start on now:
        // one held since before the target changed is another machine's.
        guard !Task.isCancelled, self.target?.id == target.id else { return }
        (catalog, catalogOf) = (loaded, target.id)
        let defaults = target.info?.defaults
        let usual = ModelSelection(
            choice: ModelChoice(provider: usualName, model: defaults?.model ?? loaded?.models.first ?? ""),
            effort: defaults?.effort ?? "medium"
        )
        let before = selection
        selection = (loaded ?? Catalog()).settled(before, usual: usual)
        if before.deliberate, !selection.deliberate {
            // a pick by hand is not moved without a word.
            error = "\(name(of: target.id)) does not offer \(before.choice.model) on \(before.choice.provider). "
                + "The model is now \(selection.choice.model)."
        }
    }

    /// The choice as `target` takes it, checked whole against that
    /// machine's own catalog right before it is sent.
    func checked(on target: Machine) throws -> StartSettings {
        guard catalogOf == target.id else {
            throw StartRefusal("Still reading what \(name(of: target.id)) offers. Try again in a moment.")
        }
        // the machine's usual is its own to know; a pick by hand is not.
        if selection.deliberate, let catalog,
           !catalog.offers(selection.choice) || !catalog.accepts(selection.effort, for: selection.choice)
        {
            throw StartRefusal("\(name(of: target.id)) does not offer this model and effort. Choose another.")
        }
        return StartSettings(selection, usual: usualName)
    }
}

/// How the place a session starts in is named and chosen.
private extension NewSessionView {
    var placeName: String {
        switch place {
        case .ownFolder, .repositories: "Own folder"
        case let .directory(path): URL(fileURLWithPath: path).lastPathComponent
        }
    }

    var chosen: [EvClient.Repository] {
        place.chosen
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
}
