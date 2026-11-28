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
/// is on screen, and the older one waits behind it; the same snapshot
/// again raises nothing.
@MainActor
@Test
func aReconnectBannersTheNewestUnseenQuestion() throws {
    let (newer, older) = try (question("s2", id: "q2"), question("s1", id: "q1"))

    let alerts = Alerts()
    let stream = alerts.begin(Endpoint(baseURL: server, token: ""))
    alerts.apply(.snapshot([]), from: server, stream: stream)
    alerts.apply(.snapshot([newer, older]), from: server, stream: stream)
    #expect(alerts.shown?.notice == newer)
    alerts.dismissShown()
    #expect(alerts.shown?.notice == older)
    alerts.dismissShown()
    alerts.apply(.snapshot([newer, older]), from: server, stream: stream)
    #expect(alerts.shown == nil, "an identical reconnect banners neither again")

    let onScreen = Alerts()
    let shown = onScreen.begin(Endpoint(baseURL: server, token: ""))
    onScreen.appeared(SessionRef(server: server, id: "s2"))
    onScreen.apply(.snapshot([]), from: server, stream: shown)
    onScreen.apply(.snapshot([newer, older]), from: server, stream: shown)
    #expect(onScreen.shown?.notice == older)
}

/// An upsert into a large fold still raises the new question: the fold
/// is updated in place, not copied out and back (`Alerts.apply`). Timing
/// is left to a perf lane: a shared simulator's stalls would make a
/// wall-clock bound flaky here.
@MainActor
@Test(arguments: [100, 1000, 10000])
func anUpsertIntoALargeFoldRaisesTheNewQuestion(seeded: Int) throws {
    let alerts = Alerts()
    let stream = alerts.begin(Endpoint(baseURL: server, token: ""))
    let notices = try (0 ..< seeded).map { try question("s\($0)", id: "q\($0)") }
    alerts.apply(.snapshot(notices), from: server, stream: stream)
    let fresh = try question("new", id: "qn")
    alerts.apply(.upsert(fresh), from: server, stream: stream)
    #expect(alerts.shown?.notice == fresh)
}

private let b = URL(string: "http://b.test:7448")!

/// A machine removed or paired again under another token takes its
/// notices with it (#1541): its banner and the ask a link left go, a
/// frame its old stream had on the way to the main actor raises nothing,
/// the other machine is as it was, and a replacement at the same address
/// starts with a fold of its own, so it raises its own first notice.
@MainActor
@Test(arguments: [false, true])
func aRetiredMachinesHeldFrameNeverRaises(repaired: Bool) throws {
    let (oldA, newA) = (Endpoint(baseURL: server, token: "old"), Endpoint(baseURL: server, token: "new"))
    let other = Endpoint(baseURL: b, token: "")
    let (qA, qB) = try (question("s1", id: "q1"), question("s9", id: "q9"))
    let alerts = Alerts()
    let (sa, sb) = (alerts.begin(oldA), alerts.begin(other))
    alerts.apply(.snapshot([]), from: server, stream: sa)
    alerts.apply(.snapshot([]), from: b, stream: sb)
    alerts.apply(.upsert(qA), from: server, stream: sa)
    alerts.apply(.upsert(qB), from: b, stream: sb)
    #expect(alerts.shown?.notice == qA)
    alerts.ask(SessionLink(server: server, id: "s1", ask: .question("q1")))

    alerts.retain(repaired ? [newA, other] : [other])
    #expect(alerts.shown?.notice == qB, "the retired machine's banner stayed, or B's waiting one went")
    #expect(alerts.asked == nil, "the retired machine's ask stayed")
    alerts.dismissShown()
    // a frame of A's old stream, already on its way.
    try alerts.apply(.upsert(question("s2", id: "q2")), from: server, stream: sa)
    #expect(alerts.shown == nil, "a frame of the retired stream raised a banner")

    // B as it was: what it raised stays raised, and a new question shows.
    alerts.apply(.upsert(qB), from: b, stream: sb)
    #expect(alerts.shown == nil, "B's fold was reset")
    let qB2 = try question("s8", id: "q8")
    alerts.apply(.upsert(qB2), from: b, stream: sb)
    #expect(alerts.shown?.notice == qB2)
    alerts.dismissShown()

    guard repaired else { return }
    let fresh = alerts.begin(newA)
    alerts.apply(.snapshot([]), from: server, stream: fresh)
    alerts.apply(.upsert(qA), from: server, stream: fresh)
    #expect(alerts.shown?.notice == qA, "the new A inherited the old stream's fold")
}

/// Retiring A leaves B's banner and B's ask where they are.
@MainActor
@Test
func retiringAMachineLeavesAnothersBannerAndAsk() throws {
    let (endA, endB) = (Endpoint(baseURL: server, token: ""), Endpoint(baseURL: b, token: ""))
    let alerts = Alerts()
    let (sa, sb) = (alerts.begin(endA), alerts.begin(endB))
    alerts.apply(.snapshot([]), from: server, stream: sa)
    alerts.apply(.snapshot([]), from: b, stream: sb)
    try alerts.apply(.upsert(question("s1", id: "q1")), from: server, stream: sa)
    let qB = try question("s9", id: "q9")
    alerts.apply(.upsert(qB), from: b, stream: sb)
    alerts.ask(SessionLink(server: b, id: "s9", ask: .question("q9")))

    alerts.retain([endB])
    #expect(alerts.shown?.notice == qB, "B's banner went with A")
    #expect(alerts.asked?.server == b, "B's ask went with A")
}

extension Alerts {
    func dismissShown() {
        shown.map { dismiss($0.id) }
    }
}

/// A banner VoiceOver may be on stays while another machine's question
/// arrives (#1407): the newcomer waits behind it, not over it. Answered
/// elsewhere, it goes from the queue and the first banner is untouched;
/// left waiting, it shows once the first is put away or answered.
@MainActor
@Test(arguments: [false, true])
func aShownBannerStaysWhileAnotherMachinesArrives(firstAnswered: Bool) throws {
    let (endA, endB) = (Endpoint(baseURL: server, token: ""), Endpoint(baseURL: b, token: ""))
    let (qA, qB) = try (question("s1", id: "q1"), question("s9", id: "q9"))
    let alerts = Alerts()
    let (sa, sb) = (alerts.begin(endA), alerts.begin(endB))
    alerts.apply(.snapshot([]), from: server, stream: sa)
    alerts.apply(.snapshot([]), from: b, stream: sb)
    alerts.apply(.upsert(qA), from: server, stream: sa)
    let first = try #require(alerts.shown)

    alerts.apply(.upsert(qB), from: b, stream: sb)
    #expect(alerts.shown == first, "B replaced the banner on screen")
    alerts.apply(.remove(qB.id), from: b, stream: sb)
    #expect(alerts.shown == first, "B answered elsewhere took A with it")

    alerts.apply(.upsert(qB), from: b, stream: sb)
    #expect(alerts.shown == first, "B raised again")
    let qB2 = try question("s9", id: "q10")
    alerts.apply(.upsert(qB2), from: b, stream: sb)
    #expect(alerts.shown == first)
    if firstAnswered {
        alerts.apply(.remove(qA.id), from: server, stream: sa)
    } else {
        alerts.dismiss(first.id)
    }
    #expect(alerts.shown?.notice == qB2, "B's waiting question did not show after A")
    alerts.dismissShown()
    #expect(alerts.shown == nil, "B's older state outlived its newer one")
}

/// A dismissal of a banner already gone, as a late timer or a tap of the
/// view going out, leaves the banner that took its place.
@MainActor
@Test
func aLateDismissalLeavesTheNextBanner() throws {
    let alerts = Alerts()
    let stream = alerts.begin(Endpoint(baseURL: server, token: ""))
    alerts.apply(.snapshot([]), from: server, stream: stream)
    try alerts.apply(.upsert(question("s1", id: "q1")), from: server, stream: stream)
    let first = try #require(alerts.shown)
    let next = try question("s2", id: "q2")
    alerts.apply(.upsert(next), from: server, stream: stream)
    alerts.dismiss(first.id)
    #expect(alerts.shown?.notice == next)
    alerts.dismiss(first.id)
    #expect(alerts.shown?.notice == next, "a late dismissal took the next banner")
}

/// A tap captured from banner A after A was answered elsewhere opens
/// nothing and leaves B, which took its place; a tap on B opens it once.
@MainActor
@Test
func aStaleTapOpensNothing() throws {
    let alerts = Alerts()
    let stream = alerts.begin(Endpoint(baseURL: server, token: ""))
    alerts.apply(.snapshot([]), from: server, stream: stream)
    let (qA, qB) = try (question("s1", id: "q1"), question("s2", id: "q2"))
    alerts.apply(.upsert(qA), from: server, stream: stream)
    let first = try #require(alerts.shown)
    alerts.apply(.upsert(qB), from: server, stream: stream)
    alerts.apply(.remove(qA.id), from: server, stream: stream)
    let second = try #require(alerts.shown)
    #expect(second.notice == qB)

    #expect(alerts.activate(first.id) == nil, "a stale tap navigated")
    #expect(alerts.shown == second, "a stale tap took the banner on screen")
    #expect(alerts.activate(second.id) == second.link)
    #expect(alerts.activate(second.id) == nil, "the same tap opened twice")
    #expect(alerts.shown == nil)
}

/// Opening a session puts away its banner and its waiting one, and shows
/// what still waits for another.
@MainActor
@Test
func openingASessionDropsItsWaitingBanner() throws {
    let alerts = Alerts()
    let stream = alerts.begin(Endpoint(baseURL: server, token: ""))
    alerts.apply(.snapshot([]), from: server, stream: stream)
    let (q1, q2) = try (question("s1", id: "q1"), question("s2", id: "q2"))
    alerts.apply(.upsert(q1), from: server, stream: stream)
    alerts.apply(.upsert(q2), from: server, stream: stream)
    alerts.appeared(SessionRef(server: server, id: "s2"))
    #expect(alerts.shown?.notice == q1)
    alerts.appeared(SessionRef(server: server, id: "s1"))
    #expect(alerts.shown == nil, "s2's banner came back while s2 was not on screen")
}
