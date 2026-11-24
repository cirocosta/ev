@testable import ev
import EvKit
import Foundation
import Testing

private let server = URL(string: "http://a.test:7448")!

/// A question waiting in session `session`, as the notification stream
/// sends it.
private func question(_ session: String, id: String) throws -> Notice {
    let json = #"""
    {"id":"session/\#(session)","kind":"question","title":"Question","detail":"","state":"question:\#(id)",
     "target":{"session":"\#(session)"},"done":""}
    """#
    return try JSONDecoder().decode(Notice.self, from: Data(json.utf8))
}

/// Two questions that arrived while the app was away come back in one
/// snapshot, newest first: the banner is the newer one, unless its session
/// is on screen; the same snapshot again raises nothing.
@MainActor
@Test
func aReconnectBannersTheNewestUnseenQuestion() throws {
    let (newer, older) = try (question("s2", id: "q2"), question("s1", id: "q1"))

    let alerts = Alerts()
    alerts.apply(.snapshot([]), from: server)
    alerts.apply(.snapshot([newer, older]), from: server)
    #expect(alerts.shown?.notice == newer)
    alerts.dismiss()
    alerts.apply(.snapshot([newer, older]), from: server)
    #expect(alerts.shown == nil, "an identical reconnect banners neither again")

    let onScreen = Alerts()
    onScreen.appeared(SessionRef(server: server, id: "s2"))
    onScreen.apply(.snapshot([]), from: server)
    onScreen.apply(.snapshot([newer, older]), from: server)
    #expect(onScreen.shown?.notice == older)
}

/// An upsert stays cheap however many notices the fold already holds.
@MainActor
@Test(arguments: [100, 1000, 10000])
func anUpsertDoesNotCopyTheFold(seeded: Int) throws {
    let alerts = Alerts()
    let notices = try (0 ..< seeded).map { try question("s\($0)", id: "q\($0)") }
    alerts.apply(.snapshot(notices), from: server)
    let fresh = try question("new", id: "qn")
    let clock = ContinuousClock()
    let took = clock.measure { alerts.apply(.upsert(fresh), from: server) }
    #expect(alerts.shown?.notice == fresh)
    // well under a frame at any size: nothing proportional to the fold.
    #expect(took < .milliseconds(4), "\(seeded) seeded: \(took)")
}
