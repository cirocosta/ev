@testable import ev
import EvKit
import Foundation
import Testing

private func session(_ id: String, _ status: String, created: String, updated: String) throws -> SessionInfo {
    let day = "2026-11-22T"
    let json = #"{"id":"\#(id)","status":"\#(status)","created":"\#(day)\#(created)Z","updated":"\#(day)\#(updated)Z"}"#
    return try JSONDecoder().decode(SessionInfo.self, from: Data(json.utf8))
}

/// Two sessions at work swap their last activity every few seconds; the
/// order of their rows must not follow it, or a tap lands on the wrong one.
@Test
func sessionsAtWorkKeepTheirPlaces() throws {
    let before = try [
        session("a", "running", created: "10:00:00", updated: "10:05:01"),
        session("b", "running", created: "10:01:00", updated: "10:05:00"),
    ]
    let after = try [
        session("a", "running", created: "10:00:00", updated: "10:05:01"),
        session("b", "running", created: "10:01:00", updated: "10:05:09"),
    ]
    #expect(SessionsModel.ordered([before]).map(\.id) == ["b", "a"])
    #expect(SessionsModel.ordered([after]).map(\.id) == ["b", "a"])
    // one that waits on the person is as still as one at work.
    let waiting = try [
        session("a", "question", created: "10:00:00", updated: "10:09:00"),
        session("b", "running", created: "10:01:00", updated: "10:05:00"),
    ]
    #expect(SessionsModel.ordered([waiting]).map(\.id) == ["b", "a"])
}

/// Sessions at rest are placed by when they last did something.
@Test
func sessionsAtRestAreNewestFirst() throws {
    let list = try [
        session("old", "idle", created: "09:00:00", updated: "09:30:00"),
        session("new", "idle", created: "08:00:00", updated: "10:30:00"),
    ]
    #expect(SessionsModel.ordered([list]).map(\.id) == ["new", "old"])
}

// MARK: the fleet

/// The order as it was made before the fleet was sorted by places: every
/// row flattened, filtered, and sorted, then the held rows sorted back.
private func reference(_ lists: [[SessionInfo]], holding held: [SessionInfo]) -> [SessionRef?] {
    let active = { (s: SessionInfo) in s.needsAttention || s.status == "running" || s.status == "provisioning" }
    let time = { (s: SessionInfo) in (active(s) ? s.createdDate : s.updatedDate) ?? .distantPast }
    let shown = lists.flatMap(\.self).filter { !$0.archived && $0.parent == nil && $0.status != "closed" }
    let newest = shown.sorted { a, b in time(a) != time(b) ? time(a) > time(b) : a.id < b.id }
    guard !held.isEmpty else { return newest.map(\.ref) }
    let place = Dictionary(held.enumerated().map { ($1.ref, $0) }, uniquingKeysWith: { a, _ in a })
    let known = newest.filter { place[$0.ref] != nil }.sorted { place[$0.ref]! < place[$1.ref]! }
    return (newest.filter { place[$0.ref] == nil } + known).map(\.ref)
}

/// Four machines with the same ids, and the ties the order must settle
/// the same way each time: one id on several machines at one time, ids
/// at one time, rows with no time, and rows the lists leave out.
private func fleet(rows: Int = 60) throws -> [[SessionInfo]] {
    let statuses = ["idle", "running", "question", "idle", "closed", "provisioning"]
    return try (0 ..< 4).map { m in
        try (0 ..< rows).map { r in
            let minute = String(format: "%02d", (r * 13 + m) % 5)
            let more = r % 11 == 0 ? #","archive":{"reason":"done"}"# : r % 17 == 0 ? #","parent":{"id":"x"}"# : ""
            let updated = r % 19 == 0 ? "" : #","updated":"2026-11-22T10:\#(minute):00Z""#
            let json = #"{"id":"s\#(r)","status":"\#(statuses[r % statuses.count])""#
                + #","created":"2026-11-22T09:0\#(r % 3):00Z"\#(updated)\#(more)}"#
            var s = try JSONDecoder().decode(SessionInfo.self, from: Data(json.utf8))
            s.server = URL(string: "http://m\(m).test:7448")
            return s
        }
    }
}

/// The fleet is put in order as one stable sort of all its rows would put
/// it, ties included, and a held order keeps every known row in its place
/// with the new ones on top.
@Test
func theFleetIsOrderedAsOneSortOfItsRows() throws {
    let lists = try fleet()
    let free = SessionsModel.ordered(lists)
    #expect(free.map(\.ref) == reference(lists, holding: []))
    #expect(free.count == 4 * 43, "the archived, closed and child rows are left out")
    // the rows shown a moment ago, moved about while the finger held
    // them, less some that left; the fourth machine's rows are new.
    let shown = SessionsModel.ordered(Array(lists.prefix(3)))
    let held = Array((shown[(shown.count / 2)...] + shown[..<(shown.count / 2)].reversed()).dropLast(5))
    let kept = SessionsModel.ordered(lists, holding: held)
    #expect(kept.map(\.ref) == reference(lists, holding: held))
    #expect(Array(kept.suffix(held.count)) == held, "every held row in its place, under the new ones")
}

/// What is sorted is where a row is and what places it, not the session:
/// a session is hundreds of bytes, and was moved through a flattened, a
/// filtered and a sorted array, and sorted again while the order was
/// held, on each change of the fleet. Now each row shown is copied once,
/// from its place, and a held row is put back in its slot without a
/// sort.
@Test
func theFleetIsSortedByPlacesNotSessions() throws {
    #expect(MemoryLayout<SessionsModel.Place>.stride * 10 <= MemoryLayout<SessionInfo>.stride)
    let lists = try fleet()
    let places = SessionsModel.places(lists, holding: [])
    #expect(SessionsModel.ordered(lists) == places.map { lists[$0.list][$0.row] })
}
