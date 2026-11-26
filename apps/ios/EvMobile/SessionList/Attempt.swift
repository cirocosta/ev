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
struct StartSettings: Equatable {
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
    var text: String
    var revision: Int

    var plans: Bool {
        text == "/plan" || text.hasPrefix("/plan\n")
    }

    var message: String {
        let body = plans ? text.dropFirst("/plan".count) : text[...]
        return body.trimmingCharacters(in: .whitespacesAndNewlines)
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
    /// What the page showed when the person was told that the resume goes
    /// as first sent; a second Start with exactly that still showing goes.
    var warnedAt: Shown?

    struct Shown: Equatable {
        var settings: StartSettings
        var permissions: String?
        var plans: Bool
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
        after last: Attempt?, place: Workplace, project: String?, live: Bool = false, chosen: URL?, target: URL
    ) -> Attempt {
        if let last, last.matches(place: place, project: project, live: live, chosen: chosen) {
            return last
        }
        return Attempt(machine: target, id: EvID.make(), place: place, project: project, live: live)
    }

    /// Whether a start asking for this is this attempt again: the same
    /// place, project and kind, and no other machine picked by hand.
    func matches(place: Workplace, project: String?, live: Bool, chosen: URL?) -> Bool {
        self.place == place && self.project == project && self.live == live && (chosen == nil || chosen == machine)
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
    mutating func confirms(_ now: StartSettings, projectID: String?, permissions: String?, prompt: Draft?) -> Bool {
        guard let settings else {
            (settings, self.projectID, self.permissions, self.prompt) = (now, projectID, permissions, prompt)
            return true
        }
        // other permissions are a change like another model: a retry never
        // runs with other access than the page now asks without saying so.
        let plans = prompt?.plans == true
        if settings == now, self.permissions == permissions, (self.prompt?.plans == true) == plans {
            warnedAt = nil
            return true
        }
        // a warning answers for what it was shown over, once: a change
        // since, or another try after this one, is warned of again.
        let shown = Shown(settings: now, permissions: permissions, plans: plans)
        if warnedAt == shown {
            warnedAt = nil
            return true
        }
        warnedAt = shown
        return false
    }

    mutating func confirms(_ now: StartSettings) -> Bool {
        confirms(now, projectID: projectID, permissions: permissions, prompt: prompt)
    }

    /// The first request as the person can check it, for the warning that
    /// a resume goes as it was sent.
    var sentAs: String {
        let model = (settings?.model ?? "its model") + (prompt?.plans == true ? " in Plan mode" : "")
        return permissions.map { "\(model), with \($0) permissions" } ?? model
    }

    /// A refusal can release this ID only when no earlier send is in doubt.
    /// Repository preparation can fail after the server recorded the session.
    /// Check that ID on its machine before starting over.
    @MainActor mutating func settle(
        after error: any Error,
        lookup: @MainActor (String) async throws -> Void
    ) async -> Bool {
        if !uncertain, let refusal = error as? EvError, refusal.isCreateRefusal {
            guard case .repositories = place else { return true }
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

    init(text: String = "") {
        self.text = text
    }

    var draft: Draft {
        Draft(text: text, revision: revision)
    }

    mutating func edit(_ new: String) {
        guard new != text else { return }
        text = new
        revision += 1
    }

    /// Takes the draft a started session sent: only that revision,
    /// unedited since; never for a voice start, which sent none.
    @discardableResult
    mutating func consume(_ sent: Draft?) -> Bool {
        guard let sent, sent.revision == revision else { return false }
        edit("")
        return true
    }
}
