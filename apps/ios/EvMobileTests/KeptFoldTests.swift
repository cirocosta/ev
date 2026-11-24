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

/// A kept log of 5,000 records, handed over at once, is folded with the
/// main actor free every 128 records at most: a heartbeat on the actor,
/// the stand-in for drawing and touches, runs between slices. The bound
/// is records folded between beats, not a time (#1422).
@MainActor
@Test
func keptRecordsAreFoldedWithTheActorFreeBetweenSlices() async throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: { _ in })
    let mine = model.beginFollowing()
    let kept = try keptLog(5000)
    var seen: [UInt64] = []
    let heartbeat = Task { @MainActor in
        while !Task.isCancelled {
            seen.append(model.transcript.cursor)
            await Task.yield()
        }
    }
    let whole = await model.fold(kept: kept, as: mine)
    heartbeat.cancel()
    seen.append(model.transcript.cursor)
    #expect(whole && model.transcript.cursor == 5000)
    let runs = zip(seen, seen.dropFirst()).map { $1 - $0 }
    #expect(runs.max() ?? 0 <= UInt64(SessionModel.slice))
    #expect(seen.count > 5000 / SessionModel.slice)
}

/// A newer follower that starts while a fold waits between slices takes
/// over: the old fold stops at the slice it was at.
@MainActor
@Test
func aFoldStopsWhenANewerFollowerTakesOver() async throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: { _ in })
    let mine = model.beginFollowing()
    let newer = Task { @MainActor in model.beginFollowing() }
    let whole = try await model.fold(kept: keptLog(1000), as: mine)
    _ = await newer.value
    #expect(!whole)
    #expect(model.transcript.cursor == UInt64(SessionModel.slice))
}

/// Leaving the session cancels the follower's task while its fold waits
/// between slices, and no newer follower starts: the fold stops at the
/// slice it was at rather than fold the rest with nobody looking.
@MainActor
@Test
func aFoldStopsWhenItsTaskIsCancelled() async throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: { _ in })
    let mine = model.beginFollowing()
    let kept = try keptLog(1000)
    let fold = Task { @MainActor in await model.fold(kept: kept, as: mine) }
    // runs while the fold yields after its first slice.
    let leave = Task { @MainActor in fold.cancel() }
    let whole = await fold.value
    await leave.value
    #expect(!whole)
    #expect(model.transcript.cursor == UInt64(SessionModel.slice))
    #expect(model.follower == mine)
}
