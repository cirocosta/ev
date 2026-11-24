@testable import ev
import EvKit
import Foundation
import Testing

/// A message relayed from a child session, which belongs to the child's
/// feed: the parent's cursor moves, and none of its items change.
private func childRelay(seq: UInt64) throws -> EvClient.StreamElement {
    let line = #"{"seq":\#(seq),"time":"2026-11-21T20:00:00Z","type":"message","#
        + #""message":{"role":"assistant","text":"child","delegation":"d1"}}"#
    return try .event(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
}

/// Records that change no item make no rows: a child's relayed messages
/// in a replay and live advance the cursor, and the rows are not made
/// again for them.
@MainActor
@Test
func aChildsRelayedMessagesMakeNoRows() throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: { _ in })
    try model.receive(recordedInput(String(format: "%032x", 1), seq: 1))
    model.receive(liveFrame())
    #expect(model.caughtUp && model.projections == 1)

    // live: each relay moves the cursor and nothing else.
    try model.receive(childRelay(seq: 2))
    try model.receive(childRelay(seq: 3))
    #expect(model.transcript.cursor == 3)
    #expect(model.projections == 1)

    // a replay of relays only, after the view came back.
    _ = model.beginFollowing()
    for seq in 4 ... 20 {
        try model.receive(childRelay(seq: UInt64(seq)))
    }
    model.receive(liveFrame())
    #expect(model.transcript.cursor == 20)
    #expect(model.caughtUp && model.projections == 1)
    #expect(userRows(model).count == 1)
}
