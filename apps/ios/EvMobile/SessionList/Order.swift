import EvKit
import Foundation

extension SessionsModel {
    /// A row of the fleet, `lists[list][row]`, and what it is placed by.
    /// A session is hundreds of bytes: the fleet is put in order by these,
    /// and each row the lists show is copied once, into the result.
    struct Place {
        let time: Date
        let id: String
        let list: Int
        let row: Int

        /// Newest first. Ties, as from sessions created in one second or
        /// of one id on two machines, keep the order the machines and
        /// their rows come in.
        static func newer(_ a: Place, _ b: Place) -> Bool {
            if a.time != b.time {
                return a.time > b.time
            }
            if a.id != b.id {
                return a.id < b.id
            }
            return (a.list, a.row) < (b.list, b.row)
        }
    }

    /// The sessions of `lists` the lists show, newest first, by a time
    /// that stands still while a session works: a session at work, or
    /// waiting on the person, is placed by when it was created, since its
    /// last activity changes every few seconds and rows ordered by that
    /// swap places under a finger. A session at rest is placed by when it
    /// last did something.
    ///
    /// With `held`, the rows shown while a finger is on the list, the ones
    /// still there keep their places and new ones go on top.
    nonisolated static func ordered(_ lists: [[SessionInfo]], holding held: [SessionInfo] = []) -> [SessionInfo] {
        places(lists, holding: held).map { lists[$0.list][$0.row] }
    }

    /// Where each row of `ordered` is in `lists`.
    nonisolated static func places(_ lists: [[SessionInfo]], holding held: [SessionInfo]) -> [Place] {
        let slot = Dictionary(
            held.indices.compactMap { i in held[i].ref.map { ($0, i) } },
            uniquingKeysWith: { a, _ in a }
        )
        var fresh: [Place] = []
        var kept = [Place?](repeating: nil, count: held.count)
        for l in lists.indices {
            let rows = lists[l]
            for r in rows.indices where shows(rows[r]) {
                let place = Place(time: time(rows[r]), id: rows[r].id, list: l, row: r)
                // a held row goes back where it was: no sort moves it there.
                if !slot.isEmpty, let ref = rows[r].ref, let i = slot[ref], kept[i] == nil {
                    kept[i] = place
                } else {
                    fresh.append(place)
                }
            }
        }
        fresh.sort(by: Place.newer)
        return fresh + kept.compactMap(\.self)
    }

    /// Whether the lists show a session: not one archived, closed, or
    /// working for another. An assistant has a row of its own.
    private nonisolated static func shows(_ s: SessionInfo) -> Bool {
        open(s) && s.assistant == nil
    }

    private nonisolated static func open(_ s: SessionInfo) -> Bool {
        !s.archived && s.parent == nil && s.status != "closed"
    }

    /// The chapter of a machine's assistant that is open, among its sessions.
    nonisolated static func assistant(in rows: [SessionInfo]?) -> SessionInfo? {
        rows?.first { $0.assistant != nil && open($0) }
    }

    private nonisolated static func time(_ s: SessionInfo) -> Date {
        let active = s.needsAttention || s.isAtWork
        return (active ? s.createdDate : s.updatedDate) ?? .distantPast
    }
}
