import Foundation

/// One request to rename a session: the title to save, the revision of
/// the title it was typed over, and the id that makes sending it again
/// safe. The server compares the revision, the seq of the record that
/// last set the title, so any edit since fails it, a return to an older
/// text included; it looks for the id before that, so a repeat of a
/// recorded request answers that record.
public struct Rename: Equatable, Sendable {
    public let id: String
    public let title: String
    public let revision: UInt64

    /// The characters the server takes in a title.
    public static let limit = 200

    /// Whether `text` is longer than the server takes, the space around
    /// it aside.
    public static func tooLong(_ text: String) -> Bool {
        text.trimmingCharacters(in: .whitespacesAndNewlines).count > limit
    }

    public var command: Command {
        .changeTitle(title, revision: revision, request: id)
    }
}

/// What a rename sheet edits against: the title the person saw, its
/// revision, and a save whose outcome is not known. It is read once,
/// when the sheet opens, and again only after a conflict was shown: a
/// refresh behind the sheet must not let it overwrite a title the
/// person never saw.
public struct RenameForm: Equatable, Sendable {
    /// The title shown when the sheet opened, or the one a conflict told.
    public private(set) var title: String
    public private(set) var revision: UInt64
    /// A person's title stood then: an empty one resets it.
    public private(set) var custom: Bool
    /// A save whose answer was lost: the same text goes again as the
    /// same request, id and revision, which the server answers with what
    /// it recorded.
    public private(set) var unconfirmed: Rename?

    public init(title: String, info: SessionInfo?) {
        self.title = title
        revision = info?.meta?.titleRevision ?? 0
        custom = info?.meta?.title != nil
    }

    /// Something to save: another title, within the limit; an empty one
    /// only where there is a title to reset. A save that could not be
    /// confirmed can go again as it is.
    public func canSave(_ text: String) -> Bool {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !Rename.tooLong(trimmed) else { return false }
        return unconfirmed?.title == trimmed || trimmed != title && !(trimmed.isEmpty && !custom)
    }

    /// The request that saves `text`.
    public func request(_ text: String, id: () -> String = EvID.make) -> Rename {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if let unconfirmed, unconfirmed.title == trimmed {
            return unconfirmed
        }
        return Rename(id: id(), title: trimmed, revision: revision)
    }

    /// Returns true when the server checked the request id and found a
    /// stale title. Other refusals of a retry cannot settle the earlier save.
    @discardableResult
    public mutating func failed(_ request: Rename, _ error: Error) -> Bool {
        let refusal = error as? EvError
        if refusal?.status == 409, refusal?.code == "conflict", refusal?.reason == "title_revision_mismatch" {
            unconfirmed = nil
            return true
        }
        if unconfirmed != request {
            unconfirmed = refusal?.isRefusal == true ? nil : request
        }
        return false
    }

    /// The conflict was shown, with the title it found: the next save is
    /// checked against that one.
    public mutating func rebase(title: String, info: SessionInfo?) {
        self = RenameForm(title: title, info: info)
    }
}
