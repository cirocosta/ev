@testable import ev
import EvKit
import Foundation
import Testing

@MainActor
private func keptLog(_ count: UInt64) throws -> [Event] {
    try (1 ... count).map { seq in
        let line = #"{"seq":\#(seq),"type":"turn.start","turn_start":{"id":"t\#(seq)"}}"#
        return try JSONDecoder().decode(Event.self, from: Data(line.utf8))
    }
}

@MainActor
private func freshModel() throws -> SessionModel {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    return SessionModel(client: client, id: "s", info: nil, submit: { _ in })
}

/// A kept log of 5,000 records, handed over at once, is folded a slice of
/// 128 at a time, and the actor is let go at every boundary: the pause,
/// where drawing and touches run, sees exactly 128, 256, ... folded.
/// Production pauses with `Task.yield()`; the test records instead, as
/// Swift does not promise which task a yield lets run (#1422).
@MainActor
@Test
func keptRecordsAreFoldedWithTheActorFreeBetweenSlices() async throws {
    let model = try freshModel()
    let mine = model.beginFollowing()
    let reconnect = model.planningReconnect
    var seen: [UInt64] = []
    var budget = 0
    let whole = try await model
        .fold(kept: keptLog(5000), as: mine, reconnect: reconnect, sincePause: &budget) {
            seen.append(model.transcript.cursor)
        }
    let slice = UInt64(SessionModel.slice)
    #expect(whole && model.transcript.cursor == 5000)
    #expect(seen == Array(stride(from: slice, to: 5000, by: Int(slice))))
}

/// A newer follower that starts while a fold waits between slices takes
/// over: the old fold stops at the slice it was at.
@MainActor
@Test
func aFoldStopsWhenANewerFollowerTakesOver() async throws {
    let model = try freshModel()
    let mine = model.beginFollowing()
    let reconnect = model.planningReconnect
    var budget = 0
    let whole = try await model
        .fold(kept: keptLog(1000), as: mine, reconnect: reconnect, sincePause: &budget) { _ = model.beginFollowing() }
    #expect(!whole)
    #expect(model.transcript.cursor == UInt64(SessionModel.slice))
}

/// Leaving the session cancels the follower's task while its fold waits
/// between slices, and no newer follower starts: the fold stops at the
/// slice it was at rather than fold the rest with nobody looking.
@MainActor
@Test
func aFoldStopsWhenItsTaskIsCancelled() async throws {
    let model = try freshModel()
    let mine = model.beginFollowing()
    let reconnect = model.planningReconnect
    let kept = try keptLog(1000)
    let fold = Task { @MainActor in
        var budget = 0
        return await model
            .fold(kept: kept, as: mine, reconnect: reconnect, sincePause: &budget) {
                withUnsafeCurrentTask { $0?.cancel() }
            }
    }
    #expect(await !fold.value)
    #expect(model.transcript.cursor == UInt64(SessionModel.slice))
    #expect(model.follower == mine)
}

@MainActor
@Test(arguments: ["continue", "takeover", "reconnect"])
func keptChunksShareTheBudgetAndStopWhenTheFollowerChanges(interruption: String) async throws {
    let model = try freshModel()
    let mine = model.beginFollowing()
    let reconnect = model.planningReconnect
    let events = try keptLog(320)
    var budget = 0
    var paused: [UInt64] = []

    // The middle chunk crosses a slice boundary, the fourth starts on one.
    for range in [0 ..< 64, 64 ..< 192, 192 ..< 256, 256 ..< 320] {
        let folded = await model.fold(
            kept: Array(events[range]), as: mine, reconnect: reconnect, sincePause: &budget
        ) {
            paused.append(model.transcript.cursor)
            if interruption == "takeover" {
                _ = model.beginFollowing()
            }
            if interruption == "reconnect" {
                model.reconcilePlanning()
            }
        }
        if !folded {
            break
        }
    }
    let stopped = interruption != "continue"
    #expect(paused == (stopped ? [128] : [128, 256]))
    #expect(model.transcript.cursor == (stopped ? 128 : 320))
}
