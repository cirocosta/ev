import Foundation

/// How an archive asked for from inside a session went.
public enum Archived: Equatable, Sendable {
    case done
    /// A turn is running and nobody agreed to stop it: nothing was asked
    /// of the server.
    case wouldStopTurn
    /// The session is archived, but the server reported a problem after
    /// closing it, such as a workspace it could not remove. Not a refusal:
    /// asking again would not archive it any more than it is.
    case doneWith(problem: String)
}

public extension EvClient {
    /// Archives a session without stopping a turn behind the person's
    /// back. The archive route stops a turn under way, so the session is
    /// read first: when it has one and `stoppingTurn` is false, nothing
    /// is sent. What the page showed a moment ago is not asked; the server
    /// is.
    ///
    /// The server has no way yet to refuse an archive because of a turn:
    /// one that starts between the read and the archive is still stopped,
    /// and so is one that took the place of the turn the person agreed to
    /// stop. Nothing is forced past a conflict or a workspace safeguard.
    ///
    /// Throws when the server refused and the session is still open.
    func archive(_ session: String, stoppingTurn: Bool) async throws -> Archived {
        if !stoppingTurn, try await self.session(session).hasActiveTurn {
            return .wouldStopTurn
        }
        do {
            try await archive(session)
            return .done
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
