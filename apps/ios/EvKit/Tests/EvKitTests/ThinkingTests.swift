@testable import EvKit
import Foundation
import Testing

/// A `reasoning` record as the server journals it.
private func reasoning(seq: Int, ms: Int, text: String? = nil) throws -> Event {
    var body: [String: Any] = ["turn": "t1", "duration_ms": ms]
    body["text"] = text
    let record: [String: Any] = ["seq": seq, "time": "2026-11-24T08:00:00Z", "type": "reasoning", "reasoning": body]
    return try JSONDecoder().decode(Event.self, from: JSONSerialization.data(withJSONObject: record))
}

struct ThinkingTests {
    @Test func aReasoningRecordBecomesAThinkingItem() throws {
        var t = Transcript()
        try t.apply(reasoning(seq: 3, ms: 5200, text: "Checked the cache key first."))
        guard case let .thinking(item)? = t.items.last?.kind else {
            Issue.record("no thinking item")
            return
        }
        #expect(item.seconds == 5.2 && item.summary == "Checked the cache key first.")
    }

    @Test func aQuickRequestWithoutSummaryAddsNothing() throws {
        var t = Transcript()
        try t.apply(reasoning(seq: 3, ms: 400))
        #expect(t.items.isEmpty)
        try t.apply(reasoning(seq: 4, ms: 3000))
        guard case let .thinking(item)? = t.items.last?.kind else {
            Issue.record("no thinking item")
            return
        }
        #expect(item.summary == nil && item.seconds == 3)
    }

    @Test func labelsReadAsTime() {
        #expect(ThinkingLabel.text(5.2) == "Thought for 5s")
        #expect(ThinkingLabel.text(74) == "Thought for 1m 14s")
        #expect(ThinkingLabel.text(0.2) == "Thought for 1s")
    }
}
