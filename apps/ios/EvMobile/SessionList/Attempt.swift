import EvKit
import Foundation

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

/// A start from a repository that may or may not have reached the server.
struct Attempt: Equatable {
    var machine: URL
    var id: String
    var repositories: [EvClient.Repository]
    var project: String?
    /// What it was first sent with; nil until then. The server's retry of
    /// an id ignores the settings and resumes the session it made, so
    /// every try of this attempt sends these, not what the menu shows by
    /// then.
    var settings: StartSettings?
    /// The person was told once that it resumes with other settings than
    /// the menu's.
    var announced = false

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

    /// Whether the attempt may go now, when the menu says `now`. A new
    /// one goes with that, and keeps it. A resumed one goes with the
    /// settings it was sent with: when the menu says the same, at once;
    /// when it says otherwise, not the first time. The session would
    /// start on what the menu no longer shows, so the person is told
    /// once, and the next try goes.
    mutating func confirms(_ now: StartSettings) -> Bool {
        guard let settings else {
            settings = now
            return true
        }
        if settings == now || announced {
            return true
        }
        announced = true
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
    /// A directory already on the machine.
    case directory(String)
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
