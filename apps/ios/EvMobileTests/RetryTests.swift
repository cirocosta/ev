@testable import ev
import EvKit
import Foundation
import Testing

/// The records of a turn that failed, which the session stopped at.
private func failedTurn() throws -> [EvClient.StreamElement] {
    let lines = [
        #"{"seq":1,"time":"2026-11-23T18:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#,
        #"{"seq":2,"time":"2026-11-23T18:00:01Z","type":"turn.end","#
            + #""turn_end":{"id":"t1","status":"error","error":"provider (server_is_overloaded)"}}"#,
    ]
    return try lines.map { try .event(JSONDecoder().decode(Event.self, from: Data($0.utf8))) }
}

/// Lets the model's send tasks run: a command sent in error would have
/// arrived by then.
@MainActor
private func idle() async {
    for _ in 0 ..< 200 {
        await Task.yield()
    }
}

/// A failed turn can be tried again only while the follower that showed
/// it is live. The page leaves and comes back: until the new follower's
/// replay is in, the button the old rows drew sends nothing, though the
/// rows still show the failure. Once it is in, with the same failure
/// and nothing waiting, two taps send one command (#1389).
@MainActor
@Test
func aFailureIsTriedAgainOnlyByTheLiveFollower() async throws {
    let receipts = Receipts()
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: receipts.submit)
    fixtureLife(model)
    let first = model.beginFollowing()
    model.receive(.connected)
    try failedTurn().forEach(model.receive)
    model.receive(liveFrame())
    #expect(model.canTryAgain("t1"))
    // what the row's button does, as the row drawn now holds it.
    let tap = { model.tryAgain("t1") }

    // the page left: its follower ended, and its rows are still there.
    model.endFollowing(first)
    #expect(model.state.failedLast == "t1")
    #expect(!model.canTryAgain("t1"))
    tap()

    // it came back: the new stream is open, and held before `live`.
    let second = model.beginFollowing()
    model.receive(.connected)
    tap()
    try failedTurn().forEach(model.receive)
    #expect(model.state.failedLast == "t1" && model.transcript.failedLast == "t1")
    #expect(!model.canTryAgain("t1"))
    tap()
    await idle()
    #expect(receipts.posted.isEmpty)
    #expect(model.outgoing.isEmpty)

    // the replay is in: the same failure, nothing waiting.
    model.receive(liveFrame())
    // the old follower's task ends only now, and retires nothing of the new one.
    model.endFollowing(first)
    #expect(second == first + 1)
    #expect(model.canTryAgain("t1"))
    tap()
    await receipts.settle(posts: 1)
    // the first receipt is held: a second tap is not a second try.
    tap()
    await idle()
    #expect(receipts.posted.count == 1)
    #expect(model.outgoing.count == 1)
    receipts.deliver(receipts.posted[0])
    await idle()
    tap()
    await idle()
    #expect(receipts.posted.count == 1)
}

/// A stream that opens again, and one that failed for good, retire the
/// retry as well: what the feed shows may no longer be how the session
/// stands.
@MainActor
@Test
func aReconnectAndATerminalFailureRetireTheRetry() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    try failedTurn().forEach(model.receive)
    #expect(model.canTryAgain("t1"))

    // the connection was made anew, with no word of the old one's end.
    model.receive(.connected)
    #expect(!model.canTryAgain("t1"))
    model.tryAgain("t1")
    model.receive(liveFrame())
    #expect(model.canTryAgain("t1"))

    // a failure no reconnect can fix: nothing follows the session now.
    model.receive(.failed(EvError(status: 401, code: "unauthorized", message: "bad token")))
    #expect(!model.canTryAgain("t1"))
    model.tryAgain("t1")
    await idle()
    #expect(receipts.posted.isEmpty)
}
