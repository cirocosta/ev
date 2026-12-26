import EvKit
import Foundation

/// A model catalog belongs to one client and the defaults read with it.
struct StartCatalogKey: Equatable {
    var client: UUID
    var model: String?
    var provider: String?
    var effort: String?
    var retry: Int

    init(_ machine: Machine, retry: Int) {
        client = machine.client.cacheScope
        model = machine.info?.defaults.model
        provider = machine.info?.defaults.provider
        effort = machine.info?.defaults.effort
        self.retry = retry
    }
}

/// What a start asks the server to run the session on, as it goes on the
/// wire: the provider is empty for the server's usual one.
struct StartSettings: Equatable, Codable {
    var provider: String
    var model: String
    var effort: String

    init(provider: String, model: String, effort: String) {
        self.provider = provider
        self.model = model
        self.effort = effort
    }

    /// `usual` is the provider the server uses when none is named.
    init(_ selection: ModelSelection, usual: String) {
        provider = selection.choice.provider == usual ? "" : selection.choice.provider
        model = selection.choice.model
        effort = selection.effort
    }
}

/// The words a text start sends, and which revision of the draft they
/// were: equal text typed again is another revision (#1499).
struct Draft: Equatable {
    static let goalPhotoConflict = "Remove the photos or send them as a message."

    enum Mode: String, CaseIterable {
        case plan = "/plan"
        case goal = "/goal"

        static func parse(_ text: String) -> (mode: Self, text: String)? {
            for mode in allCases where text.hasPrefix(mode.rawValue) {
                let rest = text.dropFirst(mode.rawValue.count)
                guard rest.first?.isWhitespace ?? true else { return nil }
                return (mode, String(rest.drop(while: \.isWhitespace)))
            }
            return nil
        }

        /// A command in a field being typed into, or pasted there: it
        /// counts once whitespace follows it, which goes with it, so
        /// `/planner` typed a key at a time stays text, as on desk (#1915).
        static func typed(_ text: String) -> (mode: Self, text: String)? {
            guard let parsed = parse(text), text.dropFirst(parsed.mode.rawValue.count).first != nil else { return nil }
            return parsed
        }
    }

    var text: String
    var revision: Int
    var mode: Mode?

    init(text: String, revision: Int, mode: Mode?) {
        self.text = text
        self.revision = revision
        self.mode = mode
    }

    init(text: String, revision: Int) {
        let parsed = Mode.parse(text)
        self.init(text: parsed?.text ?? text, revision: revision, mode: parsed?.mode)
    }

    var message: String {
        text.trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

/// A start that may or may not have reached the server: from a
/// repository, or into its own folder. Its intent, what the person
/// asked for, decides whether a start is this one again; its request, what
/// it first sent, is what every try sends (#1387, #1499).
struct Attempt: Equatable {
    var machine: URL
    var id: String
    var place: Workplace
    /// The project as the person chose it, by name: the same on any machine.
    var project: String?
    /// The labels the person chose, before resolving their IDs on the
    /// machine. Distinct labels can have the same name.
    var chosenLabelIDs: Set<String> = []
    /// The labels sent to the machine, nil for none. Once sent, retries
    /// keep this exact payload rather than resolving the labels again.
    var labels: [SessionLabel]?
    /// A voice start sends no words.
    var live = false
    /// What it was first sent with; nil until then. The server's retry of
    /// an id ignores the settings and resumes the session it made, so
    /// every try of this attempt sends these, not what the menu shows by
    /// then.
    var settings: StartSettings?
    /// The rest of the first request: the project as that machine names
    /// it, the permissions, and the words, nil for a voice start.
    var projectID: String?
    var permissions: String?
    var prompt: Draft?
    /// The photos the words were sent with, frozen with them (#1568).
    var photos: [StartPhoto] = []
    /// The id the first message goes under, fixed with the attempt and
    /// kept with it before its create request: a start handed off twice,
    /// across a relaunch, is still one input.
    var firstInput = EvID.make()
    var planningReceipt: SessionModel.PlanningReceipt?
    /// The verified first-input record for the current created session.
    var firstInputTicket: FirstInputs.StartTicket?
    /// A goal retry may target only the life returned by its first create.
    var goalIncarnation: String?
    /// The GitHub issues the request carries, frozen with it: a retry or
    /// a resume after a relaunch sends the same request.
    var issues: [EvClient.GitHubIssueInput] = []
    /// Restored from disk after a relaunch: a try sends what was sent
    /// first, whatever the menu shows now.
    var restored = false
    /// What the page showed when the person was told that the resume goes
    /// as first sent; a second Start with exactly that still showing goes.
    var warnedAt: Shown?

    struct Shown: Equatable {
        var settings: StartSettings
        var permissions: String?
        var mode: Draft.Mode?
    }

    /// A try's outcome was not known: the server may hold the session.
    var uncertain = false
    /// The machine's pairing when the attempt was first sent: its tries
    /// and its result belong to it (#1691).
    var pairing: Endpoint?

    /// The attempt a start makes: the last one again when it asks for the
    /// same thing, so a session the server already made is resumed and not
    /// made twice. `chosen` is the machine the person picked, nil for any;
    /// `target` is the machine a new attempt would go to, which for "any
    /// machine" changes as machines get busy.
    static func next(
        after last: Attempt?, place: Workplace, project: String?, labels: [SessionLabel] = [],
        live: Bool = false, chosen: URL?, target: URL, resolveLabels: (Attempt) -> [SessionLabel]? = { _ in nil }
    ) -> Attempt {
        if let last, last.match(
            place: place, project: project, labels: labels, live: live, chosen: chosen, resolveLabels: resolveLabels
        ) != .different {
            return last
        }
        return Attempt(
            machine: target, id: EvID.make(), place: place, project: project,
            chosenLabelIDs: Set(labels.map(\.id)), labels: labels.isEmpty ? nil : labels, live: live
        )
    }

    enum Match: Equatable {
        case same, different, unresolved
    }

    /// Whether a start asks for the same place, project, label identity
    /// and kind, without picking another machine. A changed same-name
    /// selection may resolve to the same IDs on the original owner.
    func match(
        place: Workplace, project: String?, labels: [SessionLabel] = [], live: Bool, chosen: URL?,
        resolveLabels: (Attempt) -> [SessionLabel]? = { _ in nil }
    ) -> Match {
        guard self.place == place, self.project == project, self.live == live, chosen == nil || chosen == machine
        else { return .different }
        let selected = Set(labels.map(\.id))
        if chosenLabelIDs == selected {
            return .same
        }
        let sent = self.labels ?? []
        let sentIDs = Set(sent.map(\.id))
        if sentIDs == selected {
            return .same
        }
        guard Set(sent.map(\.name)) == Set(labels.map(\.name)) else { return .different }
        // Losing the owner is not evidence that the changed representative
        // identifies another label, or that the first create did not land.
        guard let resolved = resolveLabels(self) else {
            return pairing == nil && !uncertain ? .different : .unresolved
        }
        return sentIDs == Set(resolved.map(\.id)) ? .same : .different
    }

    func matches(
        place: Workplace, project: String?, labels: [SessionLabel] = [], live: Bool, chosen: URL?,
        resolveLabels: (Attempt) -> [SessionLabel]? = { _ in nil }
    ) -> Bool {
        match(
            place: place, project: project, labels: labels, live: live, chosen: chosen, resolveLabels: resolveLabels
        ) == .same
    }

    static func next(
        after last: Attempt?, repositories: [EvClient.Repository], project: String?, chosen: URL?, target: URL
    ) -> Attempt {
        next(after: last, place: .repositories(repositories), project: project, chosen: chosen, target: target)
    }

    /// Whether the attempt may go now, when the menu says `now`. A new
    /// one goes with that, and keeps it. A resumed one goes with the
    /// settings it was sent with: when the menu says the same, at once;
    /// when it says otherwise, not the first time. The session would
    /// start on what the menu no longer shows, so the person is told
    /// once, and the next try goes. A new one also keeps the rest of its
    /// request: retries never take what the page shows by then.
    mutating func confirms(
        _ now: StartSettings, projectID: String?, permissions: String?, prompt: Draft?, photos: [StartPhoto] = [],
        issues: [EvClient.GitHubIssueInput] = []
    ) -> Bool {
        guard let settings else {
            (settings, self.projectID, self.permissions, self.prompt) = (now, projectID, permissions, prompt)
            (self.photos, self.issues) = (photos, issues)
            return true
        }
        // other permissions are a change like another model: a retry never
        // runs with other access than the page now asks without saying so.
        let mode = prompt?.mode
        if settings == now, self.permissions == permissions, self.prompt?.mode == mode {
            warnedAt = nil
            return true
        }
        // a warning answers for what it was shown over, once: a change
        // since, or another try after this one, is warned of again.
        let shown = Shown(settings: now, permissions: permissions, mode: mode)
        if warnedAt == shown {
            warnedAt = nil
            return true
        }
        warnedAt = shown
        return false
    }

    mutating func confirms(_ now: StartSettings) -> Bool {
        confirms(now, projectID: projectID, permissions: permissions, prompt: prompt, photos: photos, issues: issues)
    }

    /// The first request as the person can check it, for the warning that
    /// a resume goes as it was sent.
    var sentAs: String {
        let style = switch prompt?.mode {
        case .plan: " in Plan mode"
        case .goal: " in Goal mode"
        case nil: ""
        }
        let model = (settings?.model ?? "its model") + style
        return permissions.map { "\(model), with \($0) permissions" } ?? model
    }

    /// A refusal can release this ID only when no earlier send is in doubt.
    /// Repository preparation can fail after the server recorded the session.
    /// Check that ID on its machine before starting over.
    @MainActor mutating func settle(
        after error: any Error, usesIssueInputs: Bool = false,
        lookup: @MainActor (String) async throws -> Void
    ) async -> Bool {
        if !uncertain, let refusal = error as? EvError, refusal.isCreateRefusal {
            if case .ownFolder = place, !usesIssueInputs {
                return true
            }
            do {
                try await lookup(id)
            } catch let missing as EvError where missing.status == 404 && missing.code == "not_found" {
                return true
            } catch {
                // A failed read cannot establish whether the session exists.
            }
        }
        uncertain = true
        return false
    }
}

/// Why a start was not sent, in words for the page.
struct StartRefusal: LocalizedError {
    var errorDescription: String?

    init(_ reason: String) {
        errorDescription = reason
    }
}

/// Where a new session works.
enum Workplace: Hashable {
    /// A folder of its own that the server makes.
    case ownFolder
    /// Checkouts of repositories, side by side in a volume of the
    /// session's own; never empty.
    case repositories([EvClient.Repository])

    /// The repositories the session starts from; none for a folder.
    var chosen: [EvClient.Repository] {
        if case let .repositories(all) = self {
            return all
        }
        return []
    }

    /// The repository pill's words: what is chosen, or what it is for.
    var repositoryTitle: String {
        guard let first = chosen.first else { return "Repository" }
        return chosen.count == 1 ? first.label : "\(first.name) + \(chosen.count - 1)"
    }
}

/// The start page's draft: its text, and a revision that every edit
/// bumps in the same step, so a start can tell the draft it sent from
/// newer typing, even typing that came back to the same words (#1499).
struct DraftField: Equatable {
    private(set) var text: String
    private(set) var revision = 0
    private(set) var mode: Draft.Mode?

    init(text: String = "") {
        let initial = Draft(text: text, revision: 0)
        self.text = initial.text
        mode = initial.mode
    }

    var draft: Draft {
        Draft(text: text, revision: revision, mode: mode)
    }

    /// Takes the field's text as it is, in the mode it has: the native
    /// field rewrites a command before its keystroke lands (`rewrite`), and
    /// never while text is being composed, so provisional input from a
    /// keyboard such as Japanese cannot change the mode.
    mutating func take(_ new: String) {
        update(text: new, mode: mode)
    }

    /// Sets the field from a whole draft, as a prefill: a command at its
    /// start becomes the mode.
    mutating func edit(_ new: String) {
        if let parsed = Draft.Mode.typed(new) {
            update(text: parsed.text, mode: parsed.mode)
        } else {
            update(text: new, mode: mode)
        }
    }

    /// Applies a keystroke the field is about to take, with its caret, when
    /// it completes a command: the command becomes the mode and the caret
    /// stays after what follows it. Typing on after `/plan ` must land
    /// where it was typed, not before the last letter (#1914). Nil lets
    /// the field take the keystroke as it is.
    mutating func rewrite(_ raw: String, caret: Int) -> (String, Int)? {
        guard let parsed = Draft.Mode.typed(raw) else { return nil }
        update(text: parsed.text, mode: parsed.mode)
        let removed = raw.utf16.count - parsed.text.utf16.count
        return (parsed.text, max(0, min(parsed.text.utf16.count, caret - removed)))
    }

    mutating func select(_ new: Draft.Mode?) {
        update(text: text, mode: new)
    }

    private mutating func update(text: String, mode: Draft.Mode?) {
        guard text != self.text || mode != self.mode else { return }
        self.text = text
        self.mode = mode
        revision += 1
    }

    /// Takes the draft a started session sent: only that revision,
    /// unedited since; never for a voice start, which sent none.
    @discardableResult
    mutating func consume(_ sent: Draft?) -> Bool {
        guard let sent, sent.revision == revision else { return false }
        update(text: "", mode: nil)
        return true
    }
}

extension Attempt {
    func validateOpeningCommand() throws {
        if let prompt, prompt.mode == .goal, prompt.message.utf8.count > 16384 {
            throw StartRefusal("Shorten the goal to 16,384 UTF-8 bytes or fewer.")
        }
    }

    func refusedGoal(_ error: EvError) -> Bool {
        guard prompt?.mode == .goal else { return false }
        return (error.status == 400 && error.code == "invalid")
            || (error.status == 409 && error.code == "conflict")
    }

    var requiresGuardedInput: Bool {
        guard !live else { return false }
        return prompt?.mode == .goal || requiresFirstInput
    }

    var requiresFirstInput: Bool {
        guard !live, prompt?.mode != .goal else { return false }
        return prompt?.mode == .plan || !(prompt?.message ?? "").isEmpty || !photos.isEmpty
    }

    mutating func pinGoal(session: SessionInfo) throws {
        guard prompt?.mode == .goal else { return }
        guard !uncertain, session.id == id,
              !session.incarnation.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              goalIncarnation == nil || goalIncarnation == session.incarnation
        else {
            throw StartRefusal("The original session identity is unavailable. Open the session to review your goal.")
        }
        goalIncarnation = session.incarnation
    }

    @MainActor
    func requireGuardedServer(on client: EvClient, in model: SessionsModel) async throws -> ServerInfo {
        guard self.client(in: model) != nil else { throw StartRefusal(StartPairing.replaced) }
        let known = model.machines.first { $0.client.cacheScope == client.cacheScope }?.info
        let server: ServerInfo = if let known {
            known
        } else {
            try await client.info()
        }
        guard self.client(in: model) != nil else { throw StartRefusal(StartPairing.replaced) }
        guard server.supportsSessionInputs else { throw StartRefusal(SessionModel.upgradeMessage) }
        return server
    }

    @MainActor
    @discardableResult
    func beginMode(
        on client: EvClient,
        in model: SessionsModel,
        session: SessionInfo,
        server: ServerInfo? = nil
    ) async throws -> SessionModel.PlanningReceipt? {
        guard let prompt, let mode = prompt.mode else { return nil }
        guard self.client(in: model) != nil else { throw StartRefusal(StartPairing.replaced) }
        if let server {
            guard server.supportsSessionInputs else { throw StartRefusal(SessionModel.upgradeMessage) }
        } else {
            _ = try await requireGuardedServer(on: client, in: model)
        }
        guard !session.incarnation.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            throw StartRefusal("The session's identity is unavailable.")
        }
        let command: Command
        switch mode {
        case .plan:
            command = .setPlanning(true, expectedIncarnation: session.incarnation)
        case .goal:
            guard !uncertain, session.id == id, goalIncarnation == session.incarnation else {
                throw StartRefusal(
                    "The original session identity is unavailable. Open the session to review your goal."
                )
            }
            command = .setGoal(
                id: id, objective: prompt.message, expectedIncarnation: session.incarnation,
                expect: GoalExpectation(nil)
            )
        }
        let receipt = try await client.commandReceipt(session.id, command)
        guard mode == .plan else { return nil }
        guard let sequence = receipt.seq, sequence > 0, let lineage = receipt.lineage,
              !lineage.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        else {
            throw StartRefusal("Plan confirmation was unavailable. Try starting again.")
        }
        return SessionModel.PlanningReceipt(lineage: lineage, sequence: sequence)
    }

    /// Pins the request to the pairing it is sent on.
    mutating func prepare(on client: EvClient) throws {
        pairing = client.endpoint
        try validateOpeningCommand()
    }

    /// One try of the start's request; from repositories, step by step.
    @MainActor
    func send(
        on client: EvClient, issues: [EvClient.GitHubIssueInput], progress: (String) -> Void
    ) async throws -> SessionInfo {
        guard let settings else { throw URLError(.badServerResponse) }
        if case .ownFolder = place, issues.isEmpty {
            return try await client.createSession(
                id: id, place: .ownFolder, project: projectID, labels: labels, permissions: permissions,
                provider: settings.provider, model: settings.model, effort: settings.effort
            )
        }
        let steps = client.createSession(
            id: id, from: place.chosen, issues: issues, project: projectID, labels: labels,
            permissions: permissions, provider: settings.provider, model: settings.model, effort: settings.effort
        )
        for try await step in steps {
            switch step {
            case let .progress(message): progress(message)
            case let .created(session): return session
            }
        }
        // the stream throws when it ends without a session.
        throw URLError(.badServerResponse)
    }
}
