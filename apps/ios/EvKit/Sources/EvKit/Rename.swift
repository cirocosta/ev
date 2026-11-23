import Foundation

/// The title of a session as a client last saw it: what a rename is
/// checked against, so one editor does not overwrite another.
public enum TitleSeen: Hashable, Sendable {
    /// No one named the session: its title is the automatic one.
    case automatic
    /// A person's title, exactly as the server sent it: its text, who set
    /// it and when. The server compares all of it.
    case custom(JSONValue)
    /// An older server's bare title: there is nothing to compare with.
    case unknown
}

public extension SessionInfo {
    /// The title as this entry has it, for a rename's precondition.
    var titleSeen: TitleSeen {
        meta?.titleSeen ?? .automatic
    }
}

/// One request to rename a session: the title to save, the title seen,
/// and the id that makes sending it again safe.
public struct Rename: Equatable, Sendable {
    public let id: String
    public let title: String
    public let seen: TitleSeen

    /// The characters the server takes in a title.
    public static let limit = 200

    /// Whether `text` is longer than the server takes, the space around
    /// it aside.
    public static func tooLong(_ text: String) -> Bool {
        text.trimmingCharacters(in: .whitespacesAndNewlines).count > limit
    }

    /// The request that saves `text`. `last` is a request whose outcome
    /// is not known: when this one asks the same, it goes again as
    /// itself, and the server answers with the change it recorded, if it
    /// did. Another text, or another title seen, is a new request.
    public static func next(
        after last: Rename?, text: String, seen: TitleSeen, id: () -> String = EvID.make
    ) -> Rename {
        let title = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if let last, last.title == title, last.seen == seen {
            return last
        }
        return Rename(id: id(), title: title, seen: seen)
    }

    public var command: Command {
        .changeTitle(title, seen: seen, request: id)
    }
}
