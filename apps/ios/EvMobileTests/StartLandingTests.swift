@testable import ev
import EvKit
import Foundation
import Testing

/// A start sent on A's pairing, with A paired again under another token
/// while it is under way (#1691): its result and a deferred Open land
/// nowhere under the new pairing, and an uncertain retry does not go out
/// through it. The same pairing throughout is the control.
@MainActor
struct StartLandingTests {
    private let a = URL(string: "http://a.test:7448")!
    private var old: Endpoint {
        Endpoint(baseURL: a, token: "old")
    }

    private var new: Endpoint {
        Endpoint(baseURL: a, token: "new")
    }

    private var ref: SessionRef {
        SessionRef(server: a, id: "s1")
    }

    private func attempt(on pairing: Endpoint?) -> Attempt {
        var attempt = Attempt(machine: a, id: "s1", place: .ownFolder)
        attempt.pairing = pairing
        return attempt
    }

    /// Whether a page of `started` made with `endpoint`'s client sends a
    /// first message or opens a room by itself.
    private func acts(_ started: Started?, on endpoint: Endpoint) -> Bool {
        guard let once = started?.opening(on: endpoint) else { return false }
        return !once.message.isEmpty || once.live
    }

    @Test(arguments: [false, true])
    func aHeldSuccessLandsOnlyOnItsPairing(live: Bool) {
        let done = attempt(on: old)
        let message = live ? "" : "fix the archive race"
        let started = Started(ref: ref, message: message, input: "in-1", live: live)
        let landed = started.landing(after: done, current: new)
        #expect(landed == nil, "a start sent on the old pairing opened under the new one")
        #expect(!acts(landed, on: new), "the new pairing sent or listened by itself")

        let kept = started.landing(after: done, current: old)
        #expect(acts(kept, on: old), "the same pairing lost its start")
    }

    @Test func aHeldDeferredOpenDoesNotRebind() throws {
        let started = Started(ref: ref, message: "fix it", input: "in-1")
        let waiting = try #require(started.landing(after: attempt(on: old), current: old))
        let reopened = waiting.reopened(current: new)
        #expect(reopened == nil, "Open took the new pairing")
        #expect(!acts(reopened, on: new))
        #expect(waiting.reopened(current: old) == waiting)
        #expect(acts(waiting.reopened(current: old), on: old))
    }

    @Test func anUncertainRetryGoesOnlyThroughItsPairing() {
        var done = attempt(on: old)
        done.uncertain = true
        let replaced = SessionsModel(clients: [EvClient(endpoint: new)], fetch: Lists().fetch)
        #expect(done.client(in: replaced) == nil, "the retry went out under the new pairing")
        let same = SessionsModel(clients: [EvClient(endpoint: old)], fetch: Lists().fetch)
        #expect(done.client(in: same)?.endpoint == old)
        // a first try is not pinned yet: it goes to the machine as paired now.
        #expect(attempt(on: nil).client(in: replaced)?.endpoint == new)
    }
}
