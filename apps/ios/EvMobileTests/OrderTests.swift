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
    #expect(SessionsModel.ordered(before).map(\.id) == ["b", "a"])
    #expect(SessionsModel.ordered(after).map(\.id) == ["b", "a"])
    // one that waits on the person is as still as one at work.
    let waiting = try [
        session("a", "question", created: "10:00:00", updated: "10:09:00"),
        session("b", "running", created: "10:01:00", updated: "10:05:00"),
    ]
    #expect(SessionsModel.ordered(waiting).map(\.id) == ["b", "a"])
}

/// Sessions at rest are placed by when they last did something.
@Test
func sessionsAtRestAreNewestFirst() throws {
    let list = try [
        session("old", "idle", created: "09:00:00", updated: "09:30:00"),
        session("new", "idle", created: "08:00:00", updated: "10:30:00"),
    ]
    #expect(SessionsModel.ordered(list).map(\.id) == ["new", "old"])
}
