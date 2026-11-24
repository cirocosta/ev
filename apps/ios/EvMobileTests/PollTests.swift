@testable import ev
import EvKit
import Foundation
import Testing

/// Stands in for the wait between two rounds of the poll: each round
/// waits until the test ends it.
@MainActor
final class Rounds {
    private var waiting: CheckedContinuation<Void, Never>?

    func wait() async {
        await withCheckedContinuation { waiting = $0 }
    }

    /// Ends the wait the poll is in, once it is in one.
    func next() async {
        while waiting == nil {
            await Task.yield()
        }
        waiting.take()?.resume()
    }
}

/// A machine that holds its answer delays nobody else: the others are
/// asked again each round and show what changed, while the slow one has
/// its one request out. Once it answers, it is asked again (#1413).
@MainActor
@Test
func aSlowMachineDoesNotDelayTheOthersPolls() async throws {
    let a = try #require(URL(string: "http://a.test:7448"))
    let b = try #require(URL(string: "http://b.test:7448"))
    let lists = Lists()
    let rounds = Rounds()
    let model = SessionsModel(
        clients: [a, b].map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) },
        fetch: lists.fetch
    )
    func shows(_ title: String) async {
        for _ in 0 ..< 1000 where model.sessions.map(\.displayTitle) != [title] {
            await Task.yield()
        }
        #expect(model.sessions.map(\.displayTitle) == [title])
    }
    let poll = Task { await model.poll(pause: rounds.wait) }
    await lists.settle(requests: 2)
    let (toA, toB) = try (#require(lists.requests.firstIndex(of: a)), #require(lists.requests.firstIndex(of: b)))

    // b holds its answer; a changes twice, and each change shows on the
    // round after it.
    try lists.answer(toA, title: "one")
    await shows("one")
    for (round, title) in ["two", "three"].enumerated() {
        await rounds.next()
        await lists.settle(requests: 3 + round)
        #expect(lists.requests.last == a)
        try lists.answer(2 + round, title: title)
        await shows(title)
    }
    #expect(lists.requests.count { $0 == b } == 1)
    #expect(model.reach == .waiting)

    // b answers at last, and is asked again with a on the next round.
    lists.answerEmpty(toB)
    for _ in 0 ..< 1000 where model.reach != .some {
        await Task.yield()
    }
    #expect(model.reach == .some)
    await rounds.next()
    await lists.settle(requests: 6)
    #expect(Set(lists.requests.suffix(2)) == [a, b])

    // the list leaves the screen: the answers still out are dropped.
    poll.cancel()
    try lists.answer(4, title: "after")
    try lists.answer(5, title: "after")
    await rounds.next()
    await poll.value
    #expect(model.sessions.map(\.displayTitle) == ["three"])
}
