import EvKit
import Foundation

/// A session picked for an archive of several at once (#1484): its server,
/// its id, and the life of it that was picked, so a session made since
/// under the same id is never archived in its place.
struct Picked: Hashable, Sendable {
    let ref: SessionRef
    let incarnation: String
}

extension SessionInfo {
    /// The pick of this row; nil for a row with no server yet.
    var picked: Picked? {
        ref.map { Picked(ref: $0, incarnation: incarnation) }
    }

    /// The tag a listed row carries for selection: the same type as the
    /// selection, or the list never ties the row to it. A listed row has
    /// its server; one without could never be picked.
    var pickTag: Picked {
        picked ?? Picked(ref: SessionRef(server: URL(fileURLWithPath: "/"), id: id), incarnation: incarnation)
    }

    /// Only an idle session is archived with others: one at work or
    /// waiting on the person is archived alone, where its turn is asked
    /// about.
    var pickable: Bool {
        !hasActiveTurn && !archived && status != "provisioning"
    }
}

/// How an archive of several went, said once for all of them.
struct BulkOutcome: Equatable {
    var archived = 0
    /// Became active, or has subagents running, since it was picked.
    var changed = 0
    /// Another session under the same id now.
    var replaced = 0
    /// Refused or not answered: its own reason was said for the last one.
    var failed = 0

    var settled: Bool {
        changed + replaced + failed == 0
    }

    /// "16 archived · 1 became active · 1 could not be archived".
    var summary: String {
        [
            archived > 0 ? "\(archived) archived" : nil,
            changed > 0 ? "\(changed) became active" : nil,
            replaced > 0 ? "\(replaced) replaced" : nil,
            failed > 0 ? "\(failed) could not be archived" : nil,
        ].compactMap(\.self).joined(separator: " · ")
    }
}

extension SessionsModel {
    /// Archives the sessions picked, each as the life picked and only if
    /// it is still idle, a few at a time, through the same rules as one
    /// row's archive: nothing running is stopped. Rows that did not go
    /// stay in the lists; `failure` says how all of it went.
    /// `one` archives a single row; the row's own archive unless a test
    /// stands in for the server.
    func archive(
        picked: Set<Picked>, together: Int = 4, one: (@MainActor @Sendable (SessionInfo) async -> Archived?)? = nil
    ) async -> BulkOutcome {
        let one: @MainActor @Sendable (SessionInfo) async -> Archived? = one ?? { [weak self] row in
            await self?.archive(row, stoppingTurn: false, turn: nil)
        }
        var outcome = BulkOutcome()
        var rows: [SessionInfo] = []
        for pick in picked {
            if let row = sessions.first(where: { $0.picked == pick }), row.pickable {
                rows.append(row)
            } else if sessions.contains(where: { $0.ref == pick.ref && $0.incarnation != pick.incarnation }) {
                outcome.replaced += 1
            } else {
                outcome.changed += 1
            }
        }
        for start in stride(from: 0, to: rows.count, by: max(1, together)) {
            let batch = rows[start ..< min(start + together, rows.count)]
            let answers = await withTaskGroup(of: Archived?.self) { group in
                for row in batch {
                    group.addTask { await one(row) }
                }
                var all: [Archived?] = []
                for await answer in group {
                    all.append(answer)
                }
                return all
            }
            for answer in answers {
                switch answer {
                case .done?, .doneWith?: outcome.archived += 1
                case .wouldStopTurn?, .turnMoved?, .childrenRunning?: outcome.changed += 1
                case .replaced?: outcome.replaced += 1
                case nil: outcome.failed += 1
                }
            }
        }
        failure = outcome.settled ? nil : outcome.summary
        return outcome
    }
}
