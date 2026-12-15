import EvKit
import SwiftUI

/// The app's home: say what to do, and a session starts. Where it runs,
/// on what model, and with what permissions are quiet menus with good
/// defaults; Start sends the first message in a new session.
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
    private let issues: [EvClient.GitHubIssueInput]
    @State private var field = DraftField() // text and revision, edited as one.
    @State private var editorText: String
    /// nil picks the least busy machine when Start is tapped.
    @State private var machine: URL?
    @State private var place: Workplace = .ownFolder
    @State private var project = StartProject()
    /// The model by its provider, and its effort: one choice. A name alone
    /// does not say whose model it is when two providers share it.
    @State private var selection = ModelSelection(choice: ModelChoice(provider: "", model: ""), effort: "")
    @State private var permissions = "full-access"
    @State private var catalogRead: (key: StartCatalogKey, models: Catalog?)?
    @State private var catalogRetry = 0
    @State private var starting = false
    @State private var error: String?
    @State private var progress: String?
    @State private var attempt: Attempt?
    /// A session that finished starting after this page left the screen,
    /// with the draft and photos it took.
    @State private var waiting: WaitingStart?
    /// The first message's photos, prepared and not yet uploaded (#1568).
    @State private var photos = DraftPhotos()
    /// Which message a resumed start sends, once the person chose: the
    /// saved one, or the draft (`ResumePayload`).
    @State private var resumeChoice: (id: String, useDraft: Bool)?
    @Environment(\.scenePhase) private var phase
    /// A session made whose photos did not reach it: Start tries the
    /// upload there again rather than making another.
    @State private var created: (session: SessionInfo, attempt: Attempt)?
    @State private var showing = Showing()
    @State private var addingRepository = false
    /// Repositories started from before, one `url#branch` a line.
    @AppStorage("repositories") private var savedRepositories = ""
    @State private var started = 0
    @State private var focused = false
    /// The viewport has shown the composer for this focus already.
    @State private var revealed = false
    @State private var scrollPosition = ScrollPosition()

    init(
        opening: Binding<Launch.Opening>, model: SessionsModel, scope: Scope,
        open: @escaping (Started) -> Void, showSessions: @escaping () -> Void,
        preset: EvClient.Repository? = nil, prefill: String? = nil, issues: [EvClient.GitHubIssueInput] = []
    ) {
        _opening = opening
        self.model = model
        self.scope = scope
        self.open = open
        self.showSessions = showSessions
        self.issues = issues
        _place = State(initialValue: preset.map { .repositories([$0]) } ?? .ownFolder)
        let draft = DraftField(text: prefill ?? "")
        _field = State(initialValue: draft)
        _editorText = State(initialValue: draft.text)
    }

    var body: some View {
        // one screen while it fits; past that, at large text or over a
        // keyboard, it scrolls, and the field keeps its focus (#1542).
        NewSessionViewport { height in
            ScrollView {
                VStack(spacing: 6) {
                    Spacer()
                    NewSessionHeading(mode: field.mode)
                    chips
                        .padding(.top, Space.block)
                    if !issues.isEmpty {
                        Label(
                            issues.count == 1 ? "Issue #\(issues[0].number)" : "\(issues.count) issues",
                            systemImage: "smallcircle.filled.circle"
                        )
                        .font(.footnote)
                        .foregroundStyle(Theme.inkDim)
                        .accessibilityIdentifier("issue-inputs")
                    }
                    if !photos.isEmpty {
                        StartPhotoStrip(photos: photos.items, preparing: photos.preparing, remove: photos.remove)
                            .padding(.top, Space.close)
                    }
                    photoNotes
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
                .frame(maxWidth: .infinity, minHeight: height)
                // a tap on the page's empty paper puts the keyboard away.
                .background { Color.clear.contentShape(.rect).onTapGesture { focused = false } }
            }
            .scrollBounceBehavior(.basedOnSize)
            .defaultScrollAnchor(focused ? .bottom : nil, for: .sizeChanges)
            .scrollPosition($scrollPosition)
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: height) { previous, current in
                // the editing viewport opens with the action in view: held
                // sideways, or at large text, where the composer and Start
                // otherwise sat under the keyboard. once per focus: a drag
                // that starts to put the keyboard away and comes back keeps
                // the place the person scrolled to.
                guard focused, !revealed, current < previous else { return }
                revealed = true
                scrollPosition.scrollTo(edge: .bottom)
            }
            .onChange(of: focused) { revealed = false }
            .accessibilityIdentifier("new-session-page")
        }
        .background { Theme.background.ignoresSafeArea() }
        .sheet(isPresented: $addingRepository) {
            RepositorySheet(selected: chosen, recent: repositories) { all in
                // an address added by hand is remembered; recents keep their order.
                let known = Set(repositories.map(RecentRepositories.identity))
                for repository in all where !known.contains(RecentRepositories.identity(repository)) {
                    remember(repository)
                }
                withAnimation(.snappy) { place = all.isEmpty ? .ownFolder : .repositories(all) }
            }
        }
        .animation(.smooth, value: progress)
        .onAppear {
            showing.appear()
            // a restored start holds its shared files before adoption looks.
            Task {
                await findPendingStart()
                adoptShares()
            }
            #if DEBUG
                if StartPhotoFixture.isOn, photos.isEmpty, started == 0 {
                    photos.add([{ StartPhotoFixture.png }]) { error = $0 }
                }
            #endif
        }
        // a share made while this page was already in view.
        .onChange(of: phase) { _, now in
            if now == .active {
                adoptShares()
            }
        }
        // room made in the draft takes a shared picture that waited.
        .onChange(of: photos.items.count) { before, now in
            if now < before {
                adoptShares()
            }
        }
        .onDisappear { showing.disappear() }
        .modifier(
            LiveEntry(
                request: liveRequest, machine: target.map { name(of: $0.id) }, pendingSession: waiting != nil,
                opening: $opening, error: $error
            ) { await start(live: true) }
        )
        .modifier(BrokenControls())
        // one soft tap as the idea leaves the composer.
        .sensoryFeedback(.impact(flexibility: .soft, intensity: 0.6), trigger: started)
        .toolbar {
            if let waiting {
                ToolbarItem(placement: .topBarTrailing) {
                    WaitingSessionButton(started: waiting.session, model: model) { result in
                        self.waiting = nil
                        guard let result else { return error = StartPairing.replaced }
                        if field.consume(waiting.draft) {
                            editorText = field.text
                        }
                        photos.taken(waiting.photos)
                        open(result)
                    }
                }
            } else if !model.attention.isEmpty {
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
        .task(id: catalogKey) { await loadCatalog() }
        .onAppear {
            switch scope {
            case let .machine(url): machine = machine ?? url
            case let .project(name): project.name = project.name ?? name
            case .all: break
            }
            focused = true
        }
    }

    private var modelPicker: some View {
        let name = catalog == nil ? "" : selection.choice.model
        let restriction = permissions == "ask" ? "Ask" : permissions == "read-only" ? "Read only" : nil
        let label = catalog == nil && currentCatalog != nil ? "Models unavailable" : name.isEmpty ? "Model" : name
        let title = [label, restriction].compactMap(\.self).joined(separator: " · ")
        let effort = catalog == nil ? "" : selection.effort
        return Menu { settings } label: {
            Chip(title, symbol: "cpu")
        }
        .accessibilityIdentifier("model-picker")
        .accessibilityValue(effort.isEmpty ? "" : "\(effort.capitalized) effort")
    }

    private var chips: some View {
        NewSessionChoices(
            fleet: model, target: target?.id, project: $project, machine: $machine,
            repositoryTitle: place.repositoryTitle, computerName: computerName
        ) {
            Button { addingRepository = true } label: {
                Chip(place.repositoryTitle, symbol: "arrow.triangle.branch")
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("repository-chip")
        } model: { modelPicker } computer: { computerPicker }
    }

    private var computerName: String {
        model.machines.count == 1 ? model.label(0) : model.present(machine).map(name(of:)) ?? "Least busy"
    }

    @ViewBuilder private var computerPicker: some View {
        if model.machines.count == 1 {
            Chip(model.label(0), symbol: "desktopcomputer", showsMenu: false)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Computer")
                .accessibilityValue(model.label(0))
                .accessibilityIdentifier("computer-assigned")
        } else if model.machines.count > 1 {
            Menu {
                Picker("Computer", selection: $machine) {
                    Text("Least busy").tag(URL?.none)
                    ForEach(Array(model.machines.enumerated()), id: \.element.id) { i, m in
                        Text(model.label(i)).tag(Optional(m.id))
                    }
                }
            } label: {
                Chip(computerName, symbol: "desktopcomputer")
            }
        }
    }

    private var canStart: Bool {
        canBegin && target != nil && photos.preparing == 0 && !asksPayload
            && (resumes || !field.draft.message.isEmpty || sendsPhotos)
    }

    /// Photos alone start a session; Goal mode has no first message to
    /// carry them, so its objective is still needed.
    private var sendsPhotos: Bool {
        !photos.items.isEmpty && field.mode != .goal
    }

    /// Only one completed start can be offered on return to this page.
    private var canBegin: Bool {
        !starting && waiting == nil
    }

    /// A kept text attempt the page still asks for: Start resumes it, with
    /// its own words.
    private var resumes: Bool {
        (attempt?.prompt != nil && retries(live: false)) || uploadsAgain
    }

    /// A session already made for this start still waits for its photos.
    private var uploadsAgain: Bool {
        created?.attempt.matches(place: place, project: project.name, live: false, chosen: machine) == true
    }

    private func retries(live: Bool) -> Bool {
        attempt?.settings != nil &&
            attempt?.matches(place: place, project: project.name, live: live, chosen: machine) == true
    }

    /// The chosen machine, or the least busy one that answers: fewest
    /// sessions at work, then the lowest load.
    private var target: Machine? {
        if let machine, let chosen = model.machines.first(where: { $0.id == machine }) {
            return chosen
        }
        return project.candidates(in: model).min { a, b in
            let (x, y) = (a.running + a.waiting, b.running + b.waiting)
            return x != y ? x < y : (a.info?.host?.cpuPressure ?? 1) < (b.info?.host?.cpuPressure ?? 1)
        }
    }

    private func name(of url: URL?) -> String {
        model.machines.firstIndex { $0.id == url }.map(model.label) ?? "a machine"
    }

    private var repositories: [EvClient.Repository] {
        RecentRepositories(savedRepositories).entries
    }

    private func remember(_ repository: EvClient.Repository) {
        savedRepositories = RecentRepositories(savedRepositories).recording(repository)
    }
}

private extension NewSessionView {
    /// `live` starts a session to talk to: it has no first message, and
    /// what is typed stays here. either way the session is made by
    /// `create`, with the choice checked where it goes.
    func start(live: Bool = false) async {
        // a replaced pairing cannot resume the old created session.
        if let saved = created, let old = saved.attempt.pairing,
           let current = model.client(for: saved.attempt.machine)?.endpoint, current != old
        {
            created = nil
            resumeChoice = nil
            error = StartPairing.replaced
            return
        }
        // a new start needs words, unless it speaks; a resume has its own.
        guard let target, canBegin, live ? catalog != nil || retries(live: true) : canStart else { return }
        // typing goes on while the session is made: only this draft is its.
        // a resume of the saved message checks the mode it was sent in.
        let saved = resumeChoice?.useDraft == false ? resumable?.prompt : nil
        let draft = live ? nil : saved ?? field.draft
        let images = live || field.mode == .goal ? [] : photos.items
        let asked = showing.current
        starting = true
        error = nil
        defer {
            starting = false
            progress = nil
        }
        if !live, let choice = resumeChoice, choice.useDraft, let draft {
            guard await replaceCreatedDraft(choice.id, draft: draft, photos: images),
                  await replacePendingDraft(choice.id, draft: draft, photos: images) else { return }
        }
        do {
            let session: SessionInfo, done: Attempt
            if !live, uploadsAgain, let created {
                (session, done) = created
            } else {
                // another start: a session left waiting keeps its photos
                // on disk, offered when it is opened from the list.
                created = nil
                (session, done) = try await create(on: target, live: live, draft: draft, photos: images)
            }
            try await land(session, after: done, live: live, asked: asked)
        } catch {
            self.error = ErrorText(error)?.summary ?? error.localizedDescription
        }
    }

    /// Replace only the saved payload selected for this attempt.
    func replaceCreatedDraft(_ id: String, draft: Draft, photos images: [StartPhoto]) async -> Bool {
        guard var saved = created, saved.attempt.id == id else { return true }
        let machine = saved.attempt.machine
        guard let pairing = saved.attempt.pairing, model.client(for: machine)?.endpoint == pairing else {
            error = StartPairing.replaced
            return false
        }
        do {
            let ref = SessionRef(server: machine, id: saved.session.id)
            let ticket = try await FirstInputs.shared.replaceUnattempted(
                saved.attempt, with: draft, photos: images, life: saved.session.incarnation,
                at: ref, pairing: pairing.pairing
            )
            guard model.client(for: machine)?.endpoint == pairing else { throw StartRefusal(StartPairing.replaced) }
            guard created?.attempt == saved.attempt else {
                throw StartRefusal("The saved message changed. Review it in the session.")
            }
            ResumePayload.useDraft(&saved.attempt, draft: draft, photos: images)
            saved.attempt.firstInputTicket = ticket
            created = saved
        } catch {
            self.error = ErrorText(error)?.summary ?? error.localizedDescription
            return false
        }
        return true
    }

    func replacePendingDraft(_ id: String, draft: Draft, photos images: [StartPhoto]) async -> Bool {
        if let saved = attempt, saved.id == id {
            guard let pairing = saved.pairing, model.client(for: saved.machine)?.endpoint == pairing else {
                error = StartPairing.replaced
                resumeChoice = nil
                return false
            }
            let ref = SessionRef(server: saved.machine, id: saved.id)
            if let kept = await FirstInputs.shared.pending(ref, pairing: pairing.pairing) {
                do {
                    guard let life = kept.input.expectedIncarnation else {
                        throw StartRefusal(
                            "The original session identity is unavailable. Review the saved message in the session."
                        )
                    }
                    try await FirstInputs.shared.replaceUnattempted(
                        saved,
                        with: draft,
                        photos: images,
                        life: life,
                        at: ref,
                        pairing: pairing.pairing
                    )
                    guard model.client(for: saved.machine)?.endpoint == pairing else {
                        throw StartRefusal(StartPairing.replaced)
                    }
                } catch {
                    resumeChoice = nil
                    self.error = ErrorText(error)?.summary ?? error.localizedDescription
                    return false
                }
            }
            guard attempt == saved else {
                error = "The saved message changed. Review it in the session."
                return false
            }
            var updated = saved
            ResumePayload.useDraft(&updated, draft: draft, photos: images)
            attempt = updated
        }
        return true
    }

    var composer: some View {
        let mode = field.mode
        let glow = switch mode {
        case .plan: Theme.planMode
        case .goal: Theme.goalMode
        case nil: nil as Color?
        }
        return ComposerCard(
            placeholder: (Dictation.shared.owner != nil) ? "Listening" : "Describe the task",
            text: $editorText,
            // the native field rewrites a typed command with its caret, so
            // the keys typed while it does land in order (#1914).
            native: (focus: $focused, rewrite: { raw, caret in field.rewrite(raw, caret: caret) }),
            glow: glow
        ) {
            StartPhotoMenu(
                room: mode == .goal || !canBegin ? 0 : photos.room,
                color: glow ?? Theme.inkDim, add: { photos.add($0) { error = $0 } }, refuse: { error = $0 }
            )
            if let mode {
                NewSessionModeMenu(mode: mode, color: glow ?? Theme.inkDim) { field.select($0) }
                    .transition(.opacity)
            }
        } speaking: {
            // first of the group, so that nothing else moves when it
            // steps aside for typed words.
            if liveOffer != .absent {
                LiveVoiceButton(enabled: liveOffer == .ready) {
                    Task { await start(live: true) }
                }
                .transition(.opacity)
            }
            DictationButton(text: $editorText, begin: $opening.dictates, color: glow ?? Theme.inkDim) { error = $0 }
        } action: {
            // with nothing to start it is plainly not ready; the accent
            // arrives with the text.
            ComposerAction(
                title: resumes ? "Resume" : mode == .goal ? "Set Goal" : "Start",
                symbol: mode == .goal ? "flag.fill" : "arrow.up",
                look: starting ? .busy : canStart ? .ready : .idle, accent: glow
            ) {
                Task { await start() }
            }
        }
        .tint(glow ?? .accentColor)
        .onChange(of: editorText) { _, input in
            guard input != field.text else { return }
            // what the field shows, as it shows it: a command was rewritten
            // before its keystroke landed, and composing text stays literal.
            field.take(input)
        }
        // the same inset as the chips, so their leading edges line up.
        .padding(.horizontal, Space.card)
    }

    /// Whether a conversation by voice can begin here (see `LiveRoom.offer`).
    var liveOffer: LiveRoom.Offer {
        LiveRoom.offer(
            answered: roomAnswered, draft: field.text,
            busy: !canBegin || Dictation.shared.owner != nil || (catalog == nil && !retries(live: true))
        )
    }

    /// The target has answered, so a room can be asked of it.
    var roomAnswered: Bool {
        SessionView.demoRoom || target?.info != nil
    }

    /// A link's request for a room, while this page is in view to answer
    /// it (see `LiveEntry`). It waits for the machine's catalog as well:
    /// the start checks the choice against it, and would refuse without.
    var liveRequest: LiveRoom.Request? {
        guard opening == .live, showing.visible else { return nil }
        let request = LiveRoom.request(
            answered: roomAnswered, unreachable: target == nil || target?.error != nil
        )
        return request == .starts && catalog == nil && !retries(live: true) ? .waits : request
    }

    /// Creates the session under an attempt a lost reply leaves to resume.
    func create(
        on target: Machine, live: Bool, draft: Draft?, photos: [StartPhoto]
    ) async throws -> (SessionInfo, Attempt) {
        var attempt = Attempt.next(
            after: attempt, place: place, project: project.name, live: live, chosen: machine, target: target.id
        )
        let (now, projectID): (StartSettings, String?)
        if let sent = attempt.settings {
            now = catalog == nil || attempt.restored ? sent : StartSettings(selection, usual: usualName)
            projectID = attempt.projectID
        } else {
            now = try checked(on: target)
            projectID = try project.id(in: model, on: attempt.machine, machineName: name(of: attempt.machine))
        }
        // a resume sends the photos of its first try, as its words.
        guard attempt.confirms(
            now, projectID: projectID, permissions: permissions, prompt: draft, photos: photos, issues: issues
        ) else {
            self.attempt = attempt // the menu moved on since it was sent: said once.
            throw StartRefusal(
                "A start here may already be under way, on \(attempt.sentAs). "
                    + "Start again to resume it as it was."
            )
        }
        guard let client = attempt.client(in: model) else {
            // paired again since it was sent: its tries were the old pairing's.
            self.attempt = nil
            guard model.client(for: attempt.machine) != nil else { throw URLError(.cannotFindHost) }
            throw StartRefusal(StartPairing.replaced)
        }
        let server: ServerInfo? = if attempt.requiresGuardedInput {
            try await attempt.requireGuardedServer(on: client, in: model)
        } else {
            nil
        }
        try attempt.prepare(on: client)
        self.attempt = attempt
        let session: SessionInfo
        do {
            session = try await send(attempt, on: client, live: live)
        } catch {
            let finished = await attempt.settle(after: error, usesIssueInputs: !attempt.issues.isEmpty) {
                _ = try await client.session($0)
            }
            if finished {
                await PendingStarts.shared.remove(server: attempt.machine, session: attempt.id)
            }
            self.attempt = finished ? nil : attempt
            throw error
        }
        try attempt.pinGoal(session: session)
        self.attempt = attempt
        let finished = try await prepareCreated(attempt, session: session, client: client, server: server)
        self.attempt = nil
        return (session, finished)
    }

    /// Verify the saved input and apply the selected mode before opening.
    func prepareCreated(
        _ initial: Attempt, session: SessionInfo, client: EvClient, server: ServerInfo?
    ) async throws -> Attempt {
        var attempt = initial
        if attempt.requiresFirstInput {
            let admitted = try await StartPairing.admitFirst(
                attempt, session: session, client: client, current: { model.client(for: attempt.machine)?.endpoint }
            )
            switch admitted {
            case let .ready(ticket):
                attempt.firstInputTicket = ticket
            case .review:
                let ref = SessionRef(server: attempt.machine, id: session.id)
                self.attempt = nil
                resumeChoice = nil
                waiting = WaitingStart(session: Started(
                    ref: ref,
                    message: "",
                    pairing: attempt.pairing,
                    recovers: true
                ))
                throw StartRefusal(
                    "The session started, but its original identity is unknown. Open it to review your saved message."
                )
            }
        }
        do {
            attempt.planningReceipt = try await attempt.beginMode(
                on: client,
                in: model,
                session: session,
                server: server
            )
            if let receipt = attempt.planningReceipt {
                try await FirstInputs.shared.confirmPlanning(
                    receipt,
                    id: attempt.firstInput,
                    life: session.incarnation,
                    at: SessionRef(server: attempt.machine, id: session.id),
                    pairing: client.endpoint.pairing
                )
            }
        } catch let refusal as EvError where attempt.refusedGoal(refusal) {
            let ref = SessionRef(server: attempt.machine, id: session.id)
            waiting = WaitingStart(session: Started(ref: ref, message: "", pairing: attempt.pairing))
            self.attempt = nil
            throw refusal
        }
        return attempt
    }
}

/// What the session runs on: a model by its provider, and its effort.
private extension NewSessionView {
    @ViewBuilder
    var settings: some View {
        if let catalog {
            Picker("Model", selection: pick) {
                ForEach(usual?.models ?? catalog.models, id: \.self) {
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
        } else if currentCatalog != nil {
            Button("Retry Loading Models", systemImage: "arrow.clockwise") {
                error = nil
                catalogRetry += 1
            }
        }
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
            guard let catalog, catalog.offers(choice) else { return }
            selection.choice = choice
            selection.deliberate = true
            selection.effort = catalog.effort(keeping: selection.effort, for: choice)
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

    var catalogKey: StartCatalogKey? {
        target.map { StartCatalogKey($0, retry: catalogRetry) }
    }

    var currentCatalog: (key: StartCatalogKey, models: Catalog?)? {
        guard let catalogRead, catalogRead.key == catalogKey else { return nil }
        return catalogRead
    }

    var catalog: Catalog? {
        currentCatalog?.models
    }

    func loadCatalog() async {
        guard let target, !Task.isCancelled else { return }
        let key = StartCatalogKey(target, retry: catalogRetry)
        catalogRead = nil
        let loaded = try? await target.client.catalog()
        // only the answer of the machine the session would start on now:
        // one held since before the target changed is another machine's.
        guard !Task.isCancelled, key == catalogKey else { return }
        catalogRead = (key, loaded)
        guard let loaded else { return }
        let defaults = target.info?.defaults
        let usual = loaded.usual(
            ModelSelection(
                choice: ModelChoice(provider: usualName, model: defaults?.model ?? loaded.models.first ?? ""),
                effort: defaults?.effort ?? "medium"
            ),
            remembered: ModelMemory().recall(on: target.id)
        )
        let before = selection
        selection = loaded.settled(before, usual: usual)
        if before.deliberate, !selection.deliberate {
            // a pick by hand is not moved without a word.
            error = "\(name(of: target.id)) does not offer \(before.choice.model) on \(before.choice.provider). "
                + "The model is now \(selection.choice.model)."
        }
    }

    /// Checks a new start against the target it will actually use.
    func checked(on target: Machine) throws -> StartSettings {
        guard let catalog else {
            let message = currentCatalog == nil ? "Still reading the server’s models. Try again in a moment."
                : "Could not load the server’s models. Open the model picker to retry."
            throw StartRefusal(message)
        }
        if selection.deliberate, !catalog.offers(selection.choice) || !catalog.accepts(
            selection.effort,
            for: selection.choice
        ) {
            throw StartRefusal("\(name(of: target.id)) does not offer this model and effort. Choose another.")
        }
        return StartSettings(selection, usual: usualName)
    }
}

/// How the place a session starts in is named and chosen.
private extension NewSessionView {
    var chosen: [EvClient.Repository] {
        place.chosen
    }
}

/// A start's photos and how its session is reached (#1568).
private extension NewSessionView {
    /// The session `done` made gets its first message: kept, its photos
    /// uploaded there, and opened, or offered later from the toolbar
    /// when this page has left the screen since the tap `asked`.
    func land(_ session: SessionInfo, after done: Attempt, live: Bool, asked: Int) async throws {
        for repository in done.place.chosen.reversed() {
            remember(repository)
        }
        let (machine, sent) = (done.machine, done.prompt)
        let message = sent?.mode == .goal ? "" : sent?.message ?? ""
        let staged = sent?.mode == .goal ? [] : done.photos
        if !message.isEmpty || !staged.isEmpty,
           session.incarnation.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        {
            throw StartRefusal("The session's identity is unavailable. Your message remains saved.")
        }
        // the session sends its first message itself, shown at once and
        // retried under one id like any other. the list catches up
        // when it is next in view: a refresh now would redraw it
        // beneath the transition.
        let ref = SessionRef(server: machine, id: session.id)
        // the pairing it was sent on, or nothing: the draft stays.
        let current = { model.client(for: machine)?.endpoint }
        guard done.pairing == current() else { return error = StartPairing.replaced }
        if done.requiresFirstInput {
            guard let ticket = done.firstInputTicket,
                  await StartPairing.canHandoff(ticket, at: ref, after: done, current: current)
            else {
                throw StartRefusal("The saved message changed. Review it in the session.")
            }
        }
        let attachments = try await upload(staged, input: done.firstInput, to: session, after: done)
        guard let landed = Started(
            ref: ref, message: message, input: done.firstInput, attachments: attachments,
            planning: sent?.mode == .plan, live: live,
            incarnation: session.incarnation.isEmpty ? nil : session.incarnation, planningReceipt: done.planningReceipt
        )
        .landing(after: done, current: current())
        else { return error = StartPairing.replaced }
        // the next start on this machine begins where this one did, as
        // the server recorded it, once the start is known to be of this
        // pairing.
        ModelMemory().remember(session, on: machine)
        guard showing.isOn(asked) else {
            // this page no longer owns the screen, or left it and
            // came back since the tap; it offers the session when it
            // is in view. without its room: a microphone opens for a
            // tap made in front of it.
            var background = landed
            background.live = false
            waiting = WaitingStart(
                session: background, draft: sent, photos: staged.map(\.id)
            )
            return
        }
        started += 1
        if field.consume(sent) {
            editorText = field.text
        }
        // only the photos it took: any added since stay.
        photos.taken(staged.map(\.id))
        open(landed)
    }

    /// The start's message is kept: its shared files and pending start
    /// go, and its photos go up to the session, through the pairing it
    /// was sent on. A failed upload leaves the made session to resume.
    func upload(
        _ staged: [StartPhoto], input: String, to session: SessionInfo, after done: Attempt
    ) async throws -> [Attachment] {
        let ref = SessionRef(server: done.machine, id: session.id)
        // kept with the start now: shared files and the pending start can go.
        await photos.kept(staged)
        #if DEBUG
            if PendingStarts.hold == "handoff", !staged.isEmpty {
                try? await Task.sleep(for: .seconds(3600))
            }
        #endif
        // its photos are marked in the inbox before the record goes.
        guard let pairing = done.pairing, model.client(for: done.machine)?.endpoint == pairing else {
            throw StartRefusal(StartPairing.replaced)
        }
        if done.requiresFirstInput {
            guard let ticket = done.firstInputTicket, await FirstInputs.shared.isCurrent(ticket, at: ref),
                  model.client(for: done.machine)?.endpoint == pairing
            else {
                throw StartRefusal("The saved message changed. Review it in the session.")
            }
        }
        await PendingStarts.shared.retire(
            server: done.machine, session: session.id, input: done.firstInput, pairing: pairing.pairing
        )
        resumeChoice = nil
        #if DEBUG
            if PendingStarts.hold == "upload", !staged.isEmpty {
                try? await Task.sleep(for: .seconds(3600))
            }
        #endif
        let attachments: [Attachment]
        do {
            attachments = try await StartPhoto.upload(staged, to: session, after: done, in: model) { progress = $0 }
        } catch {
            if let current = model.client(for: done.machine)?.endpoint, current != done.pairing {
                created = nil
                resumeChoice = nil
            } else {
                created = (session, done)
            }
            throw error
        }
        if !attachments.isEmpty {
            guard let pairing = done.pairing else { throw StartRefusal(StartPairing.replaced) }
            do {
                // keep both the refs and the original bytes before handing off.
                try await FirstInputs.shared.attach(
                    attachments,
                    to: input,
                    life: session.incarnation,
                    at: ref,
                    pairing: pairing.pairing
                )
            } catch {
                created = (session, done)
                throw error
            }
        }
        created = nil
        return attachments
    }

    /// One try of the request; a photo start is on disk before it goes.
    func send(_ attempt: Attempt, on client: EvClient, live: Bool) async throws -> SessionInfo {
        try await keepPending(attempt, live: live)
        return try await attempt.send(on: client, issues: attempt.issues) { progress = $0 }
    }

    /// Keeps a photo start on disk before its request goes, so a relaunch
    /// while it is out can resume it rather than lose the photos.
    func keepPending(_ attempt: Attempt, live: Bool) async throws {
        guard !live, let pending = PendingStart(attempt, inbox: ShareInbox()) else { return }
        do {
            try await PendingStarts.shared.save(pending)
        } catch {
            throw StartRefusal("The photos could not be kept for this start. Nothing was sent.")
        }
        #if DEBUG
            if PendingStarts.hold == "create" {
                try? await Task.sleep(for: .seconds(3600))
            }
        #endif
    }

    /// The start Start would resume, with its saved words and photos.
    var resumable: Attempt? {
        if uploadsAgain {
            return created?.attempt
        }
        return attempt?.prompt != nil && retries(live: false) ? attempt : nil
    }

    /// Its saved message is not the draft, and the person has not said
    /// which goes: Start waits for that choice.
    var asksPayload: Bool {
        guard let resumable, resumeChoice?.id != resumable.id else { return false }
        return ResumePayload.differs(resumable, draft: field.draft, photos: photos.items)
    }

    /// Shared pictures that wait for room, and a start whose saved
    /// message differs from the draft.
    @ViewBuilder var photoNotes: some View {
        if photos.sharesWaiting > 0 {
            let waiting = photos.sharesWaiting
            Text("\(waiting) more shared picture\(waiting == 1 ? "" : "s") wait for room.")
                .font(.footnote)
                .foregroundStyle(Theme.inkDim)
                .accessibilityIdentifier("shares-waiting")
        }
        if asksPayload, let resumable {
            SavedStartCard(attempt: resumable, machine: name(of: resumable.machine), busy: !canBegin) {
                resumeChoice = (resumable.id, false)
                Task { await start() }
            } useDraft: {
                useDraft(instead: resumable)
            }
            .padding(.top, Space.close)
        }
    }

    /// A photo start an earlier launch left with its request out comes
    /// back as this page's attempt, with its place, machine and settings:
    /// its card shows what it saved, and Start waits for a choice.
    func findPendingStart() async {
        guard attempt == nil, created == nil else { return }
        guard let (start, client) = await PendingStarts.shared.offered(in: model) else { return }
        let inbox = ShareInbox()
        let previews = await Task.detached { start.photos.map { Composer.thumbnail($0.bytes) } }.value
        guard attempt == nil, !starting,
              let restored = start.attempt(pairing: client.endpoint, previews: previews, inbox: inbox)
        else { return }
        // its shared files are its own: no adoption takes them again.
        photos.hold(restored.photos)
        attempt = restored
        place = restored.place
        project.name = restored.project
        machine = start.server
        permissions = start.permissions ?? permissions
    }

    /// The person would rather send the draft under the same id. An
    /// empty draft takes the saved words and photos first, to edit.
    func useDraft(instead saved: Attempt) {
        resumeChoice = (saved.id, true)
        guard field.text.isEmpty, photos.isEmpty else { return }
        if let prompt = saved.prompt {
            field.edit((prompt.mode.map { $0.rawValue + " " } ?? "") + prompt.text)
            editorText = field.text
        }
        photos.add(saved.photos.map { item in { item.photo.bytes } }) { error = $0 }
    }

    /// Takes pictures shared from another app while this page is on screen.
    func adoptShares() {
        guard showing.visible else { return }
        photos.adoptShares { error = $0 }
    }
}
