import Foundation

/// How an archive asked for from inside a session went.
public enum Archived: Equatable, Sendable {
    case done
    /// A turn is running and nobody agreed to stop it: nothing was asked
    /// of the server. `turn` is the one the person is asked about.
    case wouldStopTurn(turn: String)
    /// The server refused because the session's turn is no longer the one
    /// the person agreed to stop, or one started since it was seen idle,
    /// or the session is another life of it than the one asked about:
    /// nothing was archived, and the person is asked again.
    case turnMoved
    /// Subagents it owns still run: nothing was archived. They can be
    /// stopped with it, named with the life of the session read before the
    /// archive was asked for; an empty `incarnation` is a session too old
    /// for that. `turn` is the turn this attempt agreed to stop, empty for
    /// a session it found idle: confirming sends the same precondition.
    case childrenRunning([ArchiveChild], incarnation: String, turn: String)
    /// The session under this id is another life than the one selected,
    /// made since under the same id: nothing was archived, and nothing is
    /// asked about it, as no stop of its turn was ever the person's to give.
    case replaced
    /// The session is archived, but the server reported a problem after
    /// closing it, such as incomplete workspace reclamation. Not a refusal:
    /// retry cleanup on the same closed session, not a new archive.
    case doneWith(problem: String)
}

public extension EvClient {
    /// Archives a session without stopping a turn behind the person's
    /// back. The session is read first: when it has a turn and
    /// `stoppingTurn` is false, nothing is sent, and the turn is named for
    /// the person to agree to. Agreed, `turn` is that turn.
    ///
    /// The turn seen goes with the archive (none, for a session seen
    /// idle), so one that starts or takes the agreed one's place meanwhile
    /// is not stopped: the server refuses, and the answer is `turnMoved`.
    /// Nothing is forced past a conflict. Owned workspace files are discarded;
    /// existing directories and history are retained.
    ///
    /// Throws when the server refused for another reason and the session
    /// is still open.
    ///
    /// `incarnation` is the life of the session the person selected, or
    /// else the one the read before the archive found. It goes with the
    /// archive, so a session made since under the same id is not closed in
    /// its place. A read that finds another life is
    /// `replaced`, before any question about its turn, and only a closed
    /// session of the selected life is read back as this archive's doing.
    func archive(
        _ session: String, stoppingTurn: Bool, turn agreed: String? = nil,
        stopping children: StopChildren? = nil, incarnation selected: String? = nil
    ) async throws -> Archived {
        // the life of the session this attempt is about, read before the
        // archive is asked for: a refusal names the children of the life
        // that refused, which is this one only if it is still the same
        // after. a confirmation already names its life.
        let chosen = selected.flatMap { $0.isEmpty ? nil : $0 }
        let read = try await preflight(
            session, stoppingTurn: stoppingTurn, pinned: children?.incarnation ?? chosen
        )
        if let early = read.outcome {
            return early
        }
        let (pinned, expected) = (read.pinned, read.closed ? nil : (read.idle ? "" : agreed))
        do {
            // the life read before the archive goes with it when none was
            // selected, so a replacement made since is refused too.
            let life = pinned.flatMap { $0.isEmpty ? nil : $0 }
            try await archive(
                session,
                expectedTurn: read.closed ? nil : (expected ?? ""),
                expectedIncarnation: life,
                stopChildren: children
            )
            return .done
        } catch let error as EvError where error.code == "archive_incarnation_mismatch" {
            return .replaced
        } catch let error as EvError where error.code == "archive_turn_mismatch" {
            return .turnMoved
        } catch let error as EvError where error.code == "child_blockers" {
            let running = ArchiveChild.list(in: error.body)
            let turn = expected ?? ""
            // a session too old to name its life: the children cannot be
            // stopped with the archive.
            guard let pinned, !pinned.isEmpty else { return .childrenRunning(running, incarnation: "", turn: turn) }
            // replaced, or not read back: the refusal may be another life's,
            // and no pin is made up for this one.
            guard let now = try? await self.session(session) else { return .turnMoved }
            guard now.incarnation == pinned else { return .replaced }
            return .childrenRunning(running, incarnation: pinned, turn: turn)
        } catch {
            // an archive can close the session and then fail to clean up:
            // how the session stands now says which it was.
            // only a closed session of the life this archive is about is its
            // doing: not another life's, and not one no life was pinned for.
            guard let pinned, !pinned.isEmpty, let now = try? await self.session(session),
                  now.archived || now.status == "closed", now.incarnation == pinned
            else {
                throw error
            }
            return .doneWith(problem: ErrorText(error)?.summary ?? error.localizedDescription)
        }
    }
}

extension EvClient {
    /// What the read before an archive found: an answer to give at once,
    /// the life this archive is about, and whether the session was idle.
    struct Preflight {
        var outcome: Archived?
        var pinned: String?
        var idle = false
        var closed = false
    }

    /// Reads the session before it is archived. Asked unprompted, a turn
    /// under way is named for the person; a session of another life than
    /// the pinned one is `replaced`, before any question about its turn.
    func preflight(
        _ session: String, stoppingTurn: Bool, pinned: String?
    ) async throws -> Preflight {
        if !stoppingTurn {
            let now = try await self.session(session)
            if let pinned, now.incarnation != pinned {
                return Preflight(outcome: .replaced)
            }
            if now.hasActiveTurn {
                return Preflight(outcome: .wouldStopTurn(turn: now.turn))
            }
            return Preflight(pinned: pinned ?? now.incarnation, idle: true, closed: now.status == "closed")
        }
        guard let pinned else {
            return await Preflight(pinned: try? self.session(session).incarnation)
        }
        // a confirmation that names the life: the archive itself refuses
        // a replacement, under the lock that closes it.
        return Preflight(pinned: pinned)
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
