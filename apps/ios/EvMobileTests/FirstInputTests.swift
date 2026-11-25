@testable import ev
import EvKit
import Foundation
import Testing

/// A start's first message outlives the app (#1566): kept from the start,
/// found again by a store made after a relaunch, sent under its original
/// id, and forgotten once the server has it.
@MainActor
@Suite struct FirstInputTests {
    let defaults: UserDefaults
    let ref = SessionRef(server: URL(string: "http://127.0.0.1:9")!, id: "s")

    init() throws {
        defaults = try #require(UserDefaults(suiteName: "first-inputs-\(UUID().uuidString)"))
    }

    func model(_ first: FirstInput?, _ receipts: Receipts, _ firsts: FirstInputs) -> SessionModel {
        let client = EvClient(endpoint: Endpoint(baseURL: ref.server, token: ""))
        return SessionModel(
            client: client, id: ref.id, info: nil, first: first?.text, firstID: first?.id,
            firsts: firsts, submit: receipts.submit
        )
    }

    /// Follows until the first message was posted, then stops following.
    func post(_ model: SessionModel, _ receipts: Receipts) async {
        let following = Task { await model.follow() }
        await until { !receipts.posted.isEmpty }
        following.cancel()
    }

    /// Yields until `done`, a bounded number of times: a broken send fails
    /// the test rather than hanging it.
    func until(_ done: () -> Bool) async {
        for _ in 0 ..< 1000 where !done() {
            await Task.yield()
        }
    }

    @Test func theFirstMessageIsSentAgainAfterARelaunch() async {
        let input = FirstInput(id: "i1", text: "fix the flaky test")
        FirstInputs(defaults: defaults).keep(input, for: ref)
        // the app ended before the session page sent it.
        let relaunched = FirstInputs(defaults: defaults)
        let found = relaunched.pending(ref)
        #expect(found == input)
        let receipts = Receipts()
        let opened = model(found, receipts, relaunched)
        await post(opened, receipts)
        #expect(receipts.posted == ["i1"], "the original id, which the server knows if it has it")
        #expect(relaunched.pending(ref) != nil, "kept while the receipt is out")
        receipts.deliver("i1")
        await until { relaunched.pending(ref) == nil }
        #expect(FirstInputs(defaults: defaults).pending(ref) == nil)
    }

    @Test func aLostReceiptKeepsItAndARefusalForgetsIt() async {
        let firsts = FirstInputs(defaults: defaults)
        let lost = FirstInput(id: "i1", text: "one")
        firsts.keep(lost, for: ref)
        let receipts = Receipts()
        await post(model(lost, receipts, firsts), receipts)
        receipts.lose("i1")
        for _ in 0 ..< 50 {
            await Task.yield()
        }
        #expect(firsts.pending(ref) == lost, "delivery unknown: opening again sends it again")

        let refused = FirstInput(id: "i2", text: "two")
        firsts.keep(refused, for: ref)
        let again = Receipts()
        await post(model(refused, again, firsts), again)
        again.reject("i2")
        await until { firsts.pending(ref) != refused }
        #expect(firsts.pending(ref) == lost, "only the refused one goes")
    }

    @Test func aDayOldStartIsNotSent() {
        let firsts = FirstInputs(defaults: defaults)
        let then = Date(timeIntervalSince1970: 1_000_000)
        firsts.keep(FirstInput(id: "i1", text: "late"), for: ref, now: then)
        #expect(firsts.pending(ref, now: then.addingTimeInterval(60)) != nil)
        #expect(firsts.pending(ref, now: then.addingTimeInterval(FirstInputs.lifetime)) == nil)
        #expect(firsts.pending(SessionRef(server: ref.server, id: "other"), now: then) == nil)
    }
}
