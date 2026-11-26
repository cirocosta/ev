@testable import ev
import EvKit
import Foundation
import Testing

/// The machines change under a list that stays (#1541): pairing B while
/// working on A keeps A's machine, client and sessions as they were, and
/// only a machine removed or paired again with another token starts over.
@MainActor
struct ReconcileTests {
    private let a = URL(string: "http://a.test:7448")!
    private let b = URL(string: "http://b.test:7448")!

    private func client(_ url: URL, _ token: String = "") -> EvClient {
        EvClient(endpoint: Endpoint(baseURL: url, token: token))
    }

    private func settled(_: SessionsModel, _ done: () -> Bool) async -> Bool {
        for _ in 0 ..< 1000 where !done() {
            await Task.yield()
        }
        return done()
    }

    @Test func anAddedMachineLeavesTheOthersAsTheyWere() async throws {
        let lists = Lists()
        let first = client(a)
        let model = SessionsModel(clients: [first], fetch: lists.fetch)
        let read = Task { await model.refresh() }
        await lists.settle(requests: 1)
        try lists.answer(0, title: "on a")
        await read.value

        let added = model.reconcile([first, client(b)])
        #expect(added == [b])
        #expect(model.machines.map(\.id) == [a, b])
        #expect(model.machines.first?.client === first, "A's client was replaced")
        #expect(model.sessions.map(\.displayTitle) == ["on a"])
        #expect(lists.requests == [a], "A was asked again for B's pairing")
        #expect(model.reconcile([first, client(b)]).isEmpty, "the same machines changed something")
    }

    @Test func anotherTokenStartsOnlyThatMachineOver() async throws {
        let lists = Lists()
        let model = SessionsModel(clients: [client(a, "old"), client(b)], fetch: lists.fetch)
        let read = Task { await model.refresh() }
        await lists.settle(requests: 2)
        try lists.answer(lists.requests.firstIndex(of: a) ?? 0, title: "on a", tag: "a1")
        try lists.answer(lists.requests.firstIndex(of: b) ?? 1, title: "on b")
        await read.value
        #expect(model.sessions.count == 2)

        // a read of A under the old token is on its way.
        let late = Task { await model.refresh(only: a) }
        await lists.settle(requests: 3)
        let changed = model.reconcile([client(a, "new"), client(b)])
        #expect(changed == [a])
        #expect(model.client(for: a)?.endpoint.token == "new")
        #expect(model.sessions.map(\.displayTitle) == ["on b"], "A's sessions under the old token stayed")
        try lists.answer(2, title: "old token")
        await late.value
        #expect(model.sessions.map(\.displayTitle) == ["on b"], "an answer to the old token was shown")

        // asked again under the new token, in full: not "unless a1".
        let again = Task { await model.refresh(only: a) }
        await lists.settle(requests: 4)
        #expect(lists.tags[3] == nil, "the new token asked with the old token's list")
        try lists.answer(3, title: "new token")
        await again.value
        #expect(Set(model.sessions.map(\.displayTitle)) == ["on b", "new token"])
    }

    @Test func aRemovedMachineTakesItsSessionsWithIt() async throws {
        let lists = Lists()
        let model = SessionsModel(clients: [client(a), client(b)], fetch: lists.fetch)
        let read = Task { await model.refresh() }
        await lists.settle(requests: 2)
        try lists.answer(lists.requests.firstIndex(of: a) ?? 0, title: "on a")
        lists.fail(lists.requests.firstIndex(of: b) ?? 1)
        await read.value
        #expect(model.error != nil)

        #expect(model.reconcile([client(a)]).isEmpty)
        #expect(model.machines.map(\.id) == [a])
        #expect(model.error == nil, "a machine no longer paired still failed")
        #expect(model.client(for: b) == nil)
        #expect(await settled(model) { model.sessions.map(\.displayTitle) == ["on a"] })
    }

    /// The new session page's machine choice: kept while its machine is
    /// paired, none once it is removed, so the chip reads Least busy.
    @Test func aRemovedMachineIsNoLongerAChoice() {
        let model = SessionsModel(clients: [client(a), client(b)], fetch: Lists().fetch)
        #expect(model.present(b) == b)
        #expect(model.present(nil) == nil)
        model.reconcile([client(a)])
        #expect(model.present(b) == nil, "a removed machine is still chosen")
        #expect(model.present(a) == a)
    }
}
