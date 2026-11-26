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

    @Test func aQuickProviderTitleAddsNothing() throws {
        var t = Transcript()
        try t.apply(reasoning(seq: 29, ms: 1300, text: "**Waiting for worker**"))
        try t.apply(reasoning(seq: 36, ms: 1260, text: "**Inspecting next_page**"))
        try t.apply(reasoning(seq: 53, ms: 1805, text: " \n"))
        #expect(t.items.isEmpty)

        let explained = "**Inspecting next_page**\n\nThe second Link header contains the next page."
        try t.apply(reasoning(seq: 54, ms: 1260, text: explained))
        guard case let .thinking(item)? = t.items.last?.kind else {
            Issue.record("no thinking item")
            return
        }
        #expect(item.summary == explained)

        let sentence = "**The stale generation can replace the newer session after retry.**"
        try t.apply(reasoning(seq: 55, ms: 1260, text: sentence))
        guard case let .thinking(bold)? = t.items.last?.kind else {
            Issue.record("no bold reasoning item")
            return
        }
        #expect(bold.summary == sentence)
    }

    @Test func labelsSayFirstOutputNotThinking() {
        #expect(ThinkingLabel.firstOutput(5.2) == "First output in 5s")
        #expect(ThinkingLabel.firstOutput(74) == "First output in 1m 14s")
        #expect(ThinkingLabel.firstOutput(0.4) == "First output in 0.4s", "a sub-second time is not rounded up")
    }

    /// Reasoning interleaved with messages and tool calls lands in journal
    /// order, one item per request that has something to show.
    @Test func aMixedReplayKeepsJournalOrder() throws {
        func record(_ seq: Int, _ type: String, _ body: [String: Any]) throws -> Event {
            let record: [String: Any] = ["seq": seq, "time": "2026-11-24T08:00:00Z", "type": type, type: body]
            return try JSONDecoder().decode(Event.self, from: JSONSerialization.data(withJSONObject: record))
        }
        let call = ["id": "c1", "name": "shell", "arguments": ["command": "ls"]] as [String: Any]
        var t = Transcript()
        var firstID: String?
        for e in try [
            record(1, "turn.start", ["id": "t1"]),
            reasoning(seq: 2, ms: 2500, text: "List the files first."),
            record(3, "message", ["role": "assistant", "text": "", "tool_calls": [call]]),
            record(4, "message", ["role": "tool", "tool_call_id": "c1", "text": "a.swift"]),
            reasoning(seq: 5, ms: 300),
            reasoning(seq: 6, ms: 5800),
            record(7, "message", ["role": "assistant", "text": "One file: a.swift."]),
        ] {
            t.apply(e)
            if e.seq == 2 {
                firstID = t.blocks.first?.id
            }
        }
        let kinds = t.items.map { item -> String in
            switch item.kind {
            case .thinking: "thinking"
            case .tool: "tool"
            case .assistant: "assistant"
            default: "other"
            }
        }
        #expect(kinds == ["thinking", "tool", "thinking", "assistant"])
        guard case let .work(_, run)? = t.blocks.first else {
            Issue.record("expected reasoning and calls in one group")
            return
        }
        #expect(run.items.map(\.seq) == [2, 3, 6])
        #expect(run.tools.map(\.call.id) == ["c1"])
        #expect(t.blocks.first?.id == firstID)
        #expect(t.blocks.count == 2)
    }
}
