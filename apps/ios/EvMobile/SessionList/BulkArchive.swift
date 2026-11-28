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

extension SessionInfo {
    /// This row is the session `id` an archive of `incarnation` closed: a
    /// row of another incarnation is a replacement made since (#1565). An
    /// archive that does not say which incarnation, as from a page whose
    /// details had not arrived, takes out only rows that do not say either;
    /// the refresh after it settles the rest. A row that does not say
    /// matches any archive.
    func isArchived(_ id: String, _ incarnation: String?) -> Bool {
        guard self.id == id else { return false }
        guard let incarnation, !incarnation.isEmpty else { return self.incarnation.isEmpty }
        return self.incarnation.isEmpty || self.incarnation == incarnation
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
    /// Picked with no life to guard the archive by: never sent, as one
    /// archived alone can be.
    var unsupported = 0
    /// Archived, of them, with a problem cleaning up after: closed, not to
    /// be archived again, but said.
    var warned = 0

    var settled: Bool {
        changed + replaced + failed + unsupported == 0
    }

    /// "16 archived · 1 became active · 1 could not be archived".
    var summary: String {
        [
            archived > 0 ? "\(archived) archived" : nil,
            warned > 0 ? "\(warned) cleanup warning\(warned == 1 ? "" : "s")" : nil,
            changed > 0 ? "\(changed) became active" : nil,
            replaced > 0 ? "\(replaced) replaced" : nil,
            failed > 0 ? "\(failed) could not be archived" : nil,
            unsupported > 0 ? "\(unsupported) need archiving one at a time on an older ev" : nil,
        ].compactMap(\.self).joined(separator: " · ")
    }

    /// Counts one row's archive answer.
    mutating func count(_ answer: Archived?) {
        switch answer {
        case .done?: archived += 1
        case .doneWith?: (archived, warned) = (archived + 1, warned + 1)
        case .wouldStopTurn?, .turnMoved?, .childrenRunning?: changed += 1
        case .replaced?: replaced += 1
        case nil: failed += 1
        }
    }
}

extension SessionsModel {
    /// Archives the sessions picked, each as the life picked and only if
    /// it is still idle, a few at a time, through the same rules as one
    /// row's archive. The server guards each by both the turn and the
    /// life under its closing lock, so nothing a read missed is closed.
    /// A pick with no life is not sent, and is said to need archiving
    /// one at a time. `failure` says how all of it went.
    ///
    /// `one` archives a single row; the row's own archive unless a test
    /// stands in for the server.
    func archive(
        picked: Set<Picked>, together: Int = 4, one: (@MainActor @Sendable (SessionInfo) async -> Archived?)? = nil
    ) async -> BulkOutcome {
        let one: @MainActor @Sendable (SessionInfo) async -> Archived? = one ?? { [weak self] row in
            await self?.archive(row, stoppingTurn: false, turn: nil)
        }
        var outcome = BulkOutcome()
        // one pass over the rows: each pick found by its key, not searched.
        var byPick: [Picked: SessionInfo] = [:]
        var lives: [SessionRef: String] = [:]
        for row in sessions {
            guard let pick = row.picked else { continue }
            byPick[pick] = row
            lives[pick.ref] = pick.incarnation
        }
        var rows: [SessionInfo] = []
        for pick in picked {
            if let row = byPick[pick], row.pickable {
                if pick.incarnation.isEmpty {
                    outcome.unsupported += 1
                } else {
                    rows.append(row)
                }
            } else if let life = lives[pick.ref], life != pick.incarnation {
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
            answers.forEach { outcome.count($0) }
        }
        // a cleanup warning leaves selecting, as all were closed, but is said.
        failure = outcome.settled && outcome.warned == 0 ? nil : ErrorText(summary: outcome.summary)
        return outcome
    }
}

/// The selection of the sessions list, while selecting (#1484). What a
/// batch archives is what the confirmation named: the picks shown then,
/// fixed when it is confirmed. While it runs nothing is picked or let go,
/// and its result is applied only to the selection it came from.
@MainActor @Observable
final class BulkSelection {
    var selecting = false
    var picked: Set<Picked> = []
    /// The picks a confirmation names, fixed when Archive is tapped.
    private(set) var pending: Set<Picked> = []
    private(set) var working = false
    /// One for each time selecting begins: a batch's result is kept only
    /// for the selection it began in.
    private var round = 0

    func begin() {
        guard !working else { return }
        (selecting, picked, round) = (true, [], round + 1)
    }

    func done() {
        guard !working else { return }
        (selecting, picked, pending) = (false, [], [])
        round += 1
    }

    /// The picks among the rows shown: those hidden by search or scope
    /// are not archived with them.
    func shown(_ rows: [SessionInfo]) -> Set<Picked> {
        picked.intersection(rows.compactMap(\.picked))
    }

    /// Fixes what Archive will send: the picks shown now.
    func confirm(_ rows: [SessionInfo]) {
        pending = shown(rows)
    }

    /// Archives what the confirmation named, through `run`, and applies
    /// the outcome to this selection only if it is still the one it began
    /// in.
    func archive(_ run: (Set<Picked>) async -> BulkOutcome) async {
        guard !working, !pending.isEmpty else { return }
        let (batch, mine) = (pending, round)
        working = true
        let outcome = await run(batch)
        working = false
        pending = []
        guard mine == round else { return }
        // a full success leaves selecting; otherwise the picks stay, and
        // those of rows that left the list are no longer shown.
        if outcome.settled {
            (selecting, picked) = (false, [])
            round += 1
        }
    }
}
