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

/// A second archive on the same server lands after the first one's fresh
/// read started: that read is fenced out, and exactly one more read of
/// that server follows it; no other machine is asked (#1497).
@MainActor
@Test
func anArchiveDuringTheFreshReadOwesOneMore() async throws {
    let a = try #require(URL(string: "http://a.test:7448"))
    let b = try #require(URL(string: "http://b.test:7448"))
    let lists = Lists()
    let model = SessionsModel(
        clients: [a, b].map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) },
        fetch: lists.fetch
    )
    let first = Task { await model.refresh() }
    await lists.settle(requests: 2)
    try lists.answer(#require(lists.requests.firstIndex(of: a)), title: "work")
    try lists.answerEmpty(#require(lists.requests.firstIndex(of: b)))
    await first.value

    model.archivedOnServer(SessionRef(server: a, id: "42"))
    await lists.settle(requests: 3)
    #expect(lists.requests[2] == a)
    // the fresh read is on its way; another session there is archived.
    model.archivedOnServer(SessionRef(server: a, id: "43"))
    for _ in 0 ..< 200 {
        await Task.yield()
    }
    #expect(lists.requests.count == 3, "nothing more while a read is on its way")
    lists.answerEmpty(2)
    for _ in 0 ..< 1000 where lists.requests.count < 4 {
        await Task.yield()
    }
    try #require(lists.requests.count == 4, "no trailing read after the second archive")
    #expect(lists.requests[3] == a)
    lists.answerEmpty(3)
    for _ in 0 ..< 200 {
        await Task.yield()
    }
    #expect(lists.requests.count == 4, "exactly one trailing read")
    #expect(!lists.requests[2...].contains(b))
}

/// A read owed after a second archive, when a session opened while the
/// first read was out: nothing is read under the open session; its close
/// catches up, as for any covered list (#1497).
@MainActor
@Test
func aReadOwedUnderAnOpenSessionWaitsForItsClose() async throws {
    let a = try #require(URL(string: "http://a.test:7448"))
    let lists = Lists()
    let model = SessionsModel(clients: [EvClient(endpoint: Endpoint(baseURL: a, token: ""))], fetch: lists.fetch)
    let first = Task { await model.refresh() }
    await lists.settle(requests: 1)
    try lists.answer(0, title: "work")
    await first.value

    model.archivedOnServer(SessionRef(server: a, id: "42"))
    await lists.settle(requests: 2)
    model.archivedOnServer(SessionRef(server: a, id: "43"))
    model.sessionOpened()
    lists.answerEmpty(1)
    for _ in 0 ..< 300 {
        await Task.yield()
    }
    #expect(lists.requests.count == 2, "a read went out under the open session")

    model.sessionClosed()
    await lists.settle(requests: 3)
    #expect(lists.requests.count == 3)
}
