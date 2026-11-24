@testable import EvKit
import Foundation
import Testing

private func notice(
    _ session: String, _ state: String, done: String = "", kind: String? = nil
) -> String {
    let kind = kind ?? String(state.split(separator: ":").first ?? "")
    return #"{"id":"session/\#(session)","kind":"\#(kind)","level":"important","title":"Question","#
        + #""detail":"t: which?","target":{"session":"\#(session)"},"state":"\#(state)","done":"\#(done)","#
        + #""created":null,"updated":null,"version":3}"#
}

private func frame(_ line: String) throws -> NoticeFrame {
    let frame = try NoticeFrame(line: Data(line.utf8))
    return try #require(frame)
}

private func snapshot(_ notices: String...) throws -> NoticeFrame {
    try frame(#"{"type":"snapshot","version":4,"notifications":[\#(notices.joined(separator: ","))]}"#)
}

private func upsert(_ notice: String) throws -> NoticeFrame {
    try frame(#"{"type":"upsert","version":5,"notification":\#(notice)}"#)
}

@Test func aNoticeSaysWhatItWaitsOn() throws {
    guard case let .upsert(question) = try upsert(notice("a", "question:q1")) else { throw CancellationError() }
    #expect(question.session == "a" && question.ask == .question("q1") && question.needsYou)
    guard case let .upsert(acted) = try upsert(notice("a", "approval:x", done: "Approved")) else {
        throw CancellationError()
    }
    #expect(acted.ask == .approval("x") && !acted.needsYou)
    guard case let .upsert(ended) = try upsert(notice("a", "ended:t1", kind: "finished")) else {
        throw CancellationError()
    }
    #expect(ended.ask == nil && !ended.needsYou)
    #expect(try NoticeFrame(line: Data(#"{"type":"ping"}"#.utf8)) == nil)
}

/// What waited before the app looked is on its lists: the first snapshot
/// raises nothing; a question asked after it is raised once.
@Test func aQuestionIsRaisedOnceAfterTheFirstSnapshot() throws {
    var fold = NoticeFold()
    #expect(try fold.apply(snapshot(notice("a", "question:q0"))).isEmpty)
    #expect(try fold.apply(upsert(notice("b", "question:q1"))).map(\.session) == ["b"])
    #expect(try fold.apply(upsert(notice("b", "question:q1"))).isEmpty)
    #expect(fold.waits("session/b", state: "question:q1"))
}

/// A reconnect's snapshot does not raise again what was raised; what was
/// asked while the stream was away is raised, and so is the next question
/// in the same slot.
@Test func aReconnectRaisesOnlyWhatIsNew() throws {
    var fold = NoticeFold()
    _ = try fold.apply(snapshot())
    _ = try fold.apply(upsert(notice("b", "question:q1")))
    let again = try fold.apply(snapshot(notice("b", "question:q1"), notice("c", "approval:x")))
    #expect(again.map(\.session) == ["c"])
    #expect(try fold.apply(upsert(notice("b", "question:q2"))).map(\.state) == ["question:q2"])
    #expect(!fold.waits("session/b", state: "question:q1"))
}

@Test func anAnsweredOrRemovedQuestionNoLongerWaits() throws {
    var fold = NoticeFold()
    _ = try fold.apply(snapshot())
    _ = try fold.apply(upsert(notice("b", "question:q1")))
    #expect(try fold.apply(upsert(notice("b", "question:q1", done: "Answered A"))).isEmpty)
    #expect(!fold.waits("session/b", state: "question:q1"))
    _ = try fold.apply(upsert(notice("c", "approval:x")))
    #expect(try fold.apply(frame(#"{"type":"remove","version":9,"id":"session/c"}"#)).isEmpty)
    #expect(!fold.waits("session/c", state: "approval:x"))
}

/// The follower asks again after the stream ends and hands on each
/// connection's frames, pings left out.
@Test func theNoticeStreamReconnects() async {
    let client = ServerStub.client { n, _ in
        switch n {
        case 0: .lines([#"{"type":"snapshot","version":1,"notifications":[]}"#, #"{"type":"ping"}"#])
        case 1: .lines([#"{"type":"snapshot","version":2,"notifications":[\#(notice("b", "question:q1"))]}"#])
        default: ServerStub.Answer(status: 401, body: Data(#"{"error":"no","code":"unauthorized"}"#.utf8))
        }
    }
    var frames: [NoticeFrame] = []
    for await frame in client.notices() {
        frames.append(frame)
    }
    #expect(frames.count == 2)
    #expect(ServerStub.requests(of: client).first?.url?.path() == "/v1/notifications/events")
}

@Test func aSessionLinkLeadsBackToItsQuestion() throws {
    let server = try #require(URL(string: "http://127.0.0.1:17448#toronto-ev"))
    let link = SessionLink(server: server, id: "abc", ask: .question("q1"))
    #expect(Launch(link: link.link) == .session(link))
    let bare = SessionLink(server: server, id: "abc")
    #expect(Launch(link: bare.link) == .session(bare))
    let approval = SessionLink(server: server, id: "abc", ask: .approval("a1"))
    #expect(Launch(link: approval.link) == .session(approval))
    #expect(try Launch(link: #require(URL(string: "ev://session?id=abc"))) == nil)
    #expect(Launch.session(link).withoutCapture == .session(link))
}
