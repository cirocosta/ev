import Foundation

/// How an archive asked for from inside a session went.
public enum Archived: Equatable, Sendable {
    case done
    /// A turn is running and nobody agreed to stop it: nothing was asked
    /// of the server. `turn` is the one the person is asked about.
    case wouldStopTurn(turn: String)
    /// The server refused because the session's turn is no longer the one
    /// the person agreed to stop, or one started since it was seen idle:
    /// nothing was archived, and the person is asked again.
    case turnMoved
    /// Subagents it owns still run: nothing was archived. They can be
    /// stopped with it, named with this life of the session; an empty
    /// `incarnation` is a session too old for that.
    case childrenRunning([ArchiveChild], incarnation: String)
    /// The session is archived, but the server reported a problem after
    /// closing it, such as a workspace it could not remove. Not a refusal:
    /// asking again would not archive it any more than it is.
    case doneWith(problem: String)
}

public extension EvClient {
    /// The capability of a server that checks an archive's turn under its
    /// closing lock (`expected_turn`).
    static let archiveTurnGuard = "archive-turn-precondition-v1"

    /// Archives a session without stopping a turn behind the person's
    /// back. The session is read first: when it has a turn and
    /// `stoppingTurn` is false, nothing is sent, and the turn is named for
    /// the person to agree to. Agreed, `turn` is that turn.
    ///
    /// On a server that `guards` the archive with the turn (nil: not known
    /// yet, so the server is asked first), the turn seen is sent with it (none, for a session seen idle), so one that
    /// starts
    /// or takes the agreed one's place meanwhile is not stopped: the
    /// server refuses, and the answer is `turnMoved`. Elsewhere such a turn
    /// is still stopped. Nothing is forced past a conflict or a workspace
    /// safeguard.
    ///
    /// Throws when the server refused for another reason and the session
    /// is still open.
    func archive(
        _ session: String, stoppingTurn: Bool, turn agreed: String? = nil, guards known: Bool? = false,
        stopping children: StopChildren? = nil
    ) async throws -> Archived {
        // not known whether the server checks the turn: it is asked, so a
        // missing answer never turns the check off unseen.
        let guards = if let known {
            known
        } else {
            try await info().capabilities.contains(Self.archiveTurnGuard)
        }
        var expected = agreed
        if !stoppingTurn {
            let now = try await self.session(session)
            if now.hasActiveTurn {
                return .wouldStopTurn(turn: now.turn)
            }
            expected = ""
        }
        do {
            // stopping children needs the turn named, whatever the guard.
            let turn = guards || children != nil ? expected ?? "" : nil
            try await archive(session, expectedTurn: turn, stopChildren: children)
            return .done
        } catch let error as EvError where error.code == "archive_turn_mismatch" {
            return .turnMoved
        } catch let error as EvError where error.code == "child_blockers" {
            let now = try? await self.session(session)
            return .childrenRunning(ArchiveChild.list(in: error.body), incarnation: now?.incarnation ?? "")
        } catch {
            // an archive can close the session and then fail to clean up:
            // how the session stands now says which it was.
            guard let now = try? await self.session(session), now.archived || now.status == "closed" else {
                throw error
            }
            return .doneWith(problem: error.localizedDescription)
        }
    }
}

public extension SessionInfo {
    /// A turn is under way, which an archive would stop. The server names
    /// a turn that waits on a person by what it waits for, `approval` or
    /// `question`, before it says `running`: all three are a turn.
    var hasActiveTurn: Bool {
        ["running", "approval", "question"].contains(status)
    }
}

/// A subagent that kept an archive from closing its parent.
public struct ArchiveChild: Decodable, Sendable, Equatable, Identifiable {
    public var id: String
    /// Empty for the parent's own machine.
    public var machine: String
    public var status: String
    /// Its state or outcome could not be confirmed.
    public var unverified: Bool

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(.id, "")
        machine = c.lenient(.machine, "")
        status = c.lenient(.status, "")
        unverified = c.lenient(.unverified, false)
    }

    enum CodingKeys: String, CodingKey { case id, machine, status, unverified }

    /// The children a `child_blockers` refusal names.
    static func list(in body: Data?) -> [ArchiveChild] {
        struct Refusal: Decodable { var children: [ArchiveChild]? }
        guard let body else { return [] }
        return (try? JSONDecoder().decode(Refusal.self, from: body))?.children ?? []
    }
}

/// The subagents an archive may stop first: those the person confirmed,
/// for this life of the parent.
public struct StopChildren: Encodable, Sendable, Equatable {
    public var incarnation: String
    public var children: [String]

    public init(incarnation: String, children: [String]) {
        self.incarnation = incarnation
        self.children = children
    }
}
