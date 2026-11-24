@testable import ev
import EvKit
import Foundation
import Testing

/// A list read that started before an archive succeeded answers after
/// it: the archived session stays gone. One fresh read of that server
/// follows; a session it shows at the same id, as a replacement would,
/// is shown, and other machines' reads are not held back (#1497).
@MainActor
@Test
func aReadFromBeforeAnArchiveDoesNotBringItBack() async throws {
    let a = try #require(URL(string: "http://a.test:7448"))
    let b = try #require(URL(string: "http://b.test:7448"))
    let lists = Lists()
    let model = SessionsModel(
        clients: [a, b].map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) },
        fetch: lists.fetch
    )
    // the session shows from a first read.
    let first = Task { await model.refresh() }
    await lists.settle(requests: 2)
    try lists.answer(#require(lists.requests.firstIndex(of: a)), title: "work")
    try lists.answerEmpty(#require(lists.requests.firstIndex(of: b)))
    await first.value
    let ref = SessionRef(server: a, id: "42")
    #expect(model.session(ref) != nil)

    // a poll starts, and its read of a is held; then the archive succeeds.
    let poll = Task { await model.refresh() }
    await lists.settle(requests: 4)
    let held = try #require(lists.requests.lastIndex(of: a))
    model.archivedOnServer(ref)
    model.archivedOnServer(ref)
    #expect(model.session(ref) == nil)

    // the read from before answers, with the session in it.
    try lists.answer(held, title: "work")
    try lists.answerEmpty(#require(lists.requests[..<4].lastIndex(of: b)))
    await poll.value
    #expect(model.session(ref) == nil, "an older read brought it back")

    // one fresh read of a only, however many archives.
    for _ in 0 ..< 1000 where lists.requests.count < 5 {
        await Task.yield()
    }
    try #require(lists.requests.count == 5, "no fresh read after the archive")
    #expect(lists.requests[4] == a)

    // the fresh read shows a session at the same id: a newer truth.
    try lists.answer(4, title: "replacement")
    for _ in 0 ..< 1000 where model.session(ref) == nil {
        await Task.yield()
    }
    #expect(model.session(ref)?.displayTitle == "replacement")
}
