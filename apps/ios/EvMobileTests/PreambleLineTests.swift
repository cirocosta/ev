@testable import ev
import EvKit
import Foundation
import Testing

/// The rows a preamble leaves: it labels its run, and is not also a
/// paragraph of the feed (docs/tools.md, "Tool-run labels").
struct PreambleLineTests {
    private struct Log {
        var transcript = Transcript()
        var seq = 0

        mutating func apply(_ type: String, _ body: [String: Any]) throws {
            seq += 1
            let key = type.replacingOccurrences(of: ".", with: "_")
            let record: [String: Any] = ["seq": seq, "time": "2026-11-25T08:00:00Z", "type": type, key: body]
            try transcript.apply(JSONDecoder().decode(Event.self, from: JSONSerialization.data(withJSONObject: record)))
        }

        mutating func say(_ text: String, phase: String? = nil, calls: [String] = []) throws {
            var body: [String: Any] = ["role": "assistant", "text": text]
            body["phase"] = phase
            body["tool_calls"] = calls.map { ["id": $0, "name": "shell", "arguments": ["command": "make \($0)"]] }
            try apply("message", body)
        }

        mutating func result(_ id: String, failed: Bool = false, exitCode: Int = 0) throws {
            try apply("message", [
                "role": "tool", "tool_call_id": id, "text": "ok", "failed": failed,
                "facts": ["shell": ["exit_code": exitCode]],
            ])
        }

        var lines: [FeedLine] {
            FeedLine.lines(of: transcript.blocks)
        }

        mutating func wait(_ id: String) throws {
            try apply("approval", ["id": "ap-\(id)", "call_id": id, "tool": "shell", "effect": "Runs make \(id)"])
        }

        mutating func decide(_ id: String, approved: Bool = true) throws {
            try apply("decision", ["approval": "ap-\(id)", "approved": approved])
        }

        /// Every place the feed shows the model's intent: as a run's label,
        /// on a waiting call's card, or as a paragraph of its own.
        func intents(_ text: String) -> Int {
            lines.count {
                switch $0.content {
                case let .work(run, _, _): run.items.contains {
                        if case let .assistant(note) = $0.kind {
                            return note == text
                        }
                        return false
                    }
                case let .item(item):
                    if case let .tool(t) = item.kind {
                        t.intent == text
                    } else {
                        false
                    }
                case let .prose(.paragraph(p)): p == text
                default: false
                }
            }
        }

        /// The waiting calls, as their cards hold them.
        var cards: [ToolItem] {
            lines.compactMap {
                if case let .item(item) = $0.content, case let .tool(t) = item.kind {
                    t
                } else {
                    nil
                }
            }
        }

        /// The prose lines' text, in order.
        var prose: [String] {
            lines.compactMap {
                if case let .prose(.paragraph(text)) = $0.content {
                    text
                } else {
                    nil
                }
            }
        }

        var runs: [Run] {
            lines.compactMap {
                if case let .work(run, after, record) = $0.content {
                    Run(tools: run.tools, after: after, record: record)
                } else {
                    nil
                }
            }
        }
    }

    /// A run of calls as its line holds it.
    private struct Run {
        let tools: [ToolItem]
        let after: String?
        let record: UInt64
    }

    @Test func aLabelledPreambleIsNotAlsoAProseRow() throws {
        var log = Log()
        try log.apply("turn.start", ["id": "t1"])
        try log.say("Run the pairing tests.", phase: "commentary")
        #expect(log.prose == ["Run the pairing tests."], "a message until calls follow it")
        try log.say("", calls: ["a", "b", "c"])
        try log.say("Build the app.", phase: "commentary", calls: ["d"])
        #expect(log.prose.isEmpty)
        #expect(log.runs.count == 1)
        #expect(log.runs.first?.tools.compactMap(\.intent) == ["Run the pairing tests.", "Build the app."])
        #expect(log.runs.first?.after == nil)
    }

    @Test func anUnusedPreambleStaysAMessage() throws {
        var log = Log()
        try log.apply("turn.start", ["id": "t1"])
        try log.say("", calls: ["a"])
        try log.result("a")
        try log.say("Check the logs next.", phase: "commentary")
        try log.apply("turn.end", ["id": "t1", "status": "done"])
        #expect(log.prose == ["Check the logs next."])
        #expect(log.runs.first?.after == "Check the logs next.")
        #expect(log.runs.first?.tools.first?.preamble == nil)
    }

    /// A labelled call that needs approval leaves its run for a card of
    /// its own: the intent goes with it, shown once throughout, and the
    /// decision and outcome are the call's as without a label.
    @Test(arguments: [false, true])
    func theIntentStaysOnceThroughAnApproval(carried: Bool) throws {
        let intent = "Build the app."
        func steps(phase: String?) throws -> [Log] {
            var log = Log()
            var seen: [Log] = []
            try log.apply("turn.start", ["id": "t1"])
            if carried {
                try log.say(intent, phase: phase)
                try log.apply("reasoning", ["turn": "t1", "duration_ms": 1200])
                try log.say("", calls: ["a"])
            } else {
                try log.say(intent, phase: phase, calls: ["a"])
            }
            seen.append(log)
            try log.wait("a")
            seen.append(log)
            try log.decide("a")
            seen.append(log)
            try log.result("a", failed: true)
            seen.append(log)
            return seen
        }
        let labelled = try steps(phase: "commentary")
        let plain = try steps(phase: nil)
        #expect(labelled.map { $0.intents(intent) } == [1, 1, 1, 1])
        #expect(labelled.map { $0.prose.contains(intent) } == [false, false, false, false])
        #expect(plain.map(\.prose) == Array(repeating: [intent], count: 4), "the control keeps it as prose")
        // the card while it waits, the decision bar's call, the outcome.
        #expect(labelled[1].cards.map(\.call.id) == ["a"])
        #expect(labelled[1].cards.first?.intent == intent)
        for (l, p) in zip(labelled, plain) {
            #expect(l.cards.map(\.call.id) == p.cards.map(\.call.id))
            #expect(l.cards.map(\.awaitsDecision) == p.cards.map(\.awaitsDecision))
            #expect(l.transcript.pendingApproval?.id == p.transcript.pendingApproval?.id)
            #expect(l.runs.map { $0.tools.map(\.approved) } == p.runs.map { $0.tools.map(\.approved) })
            #expect(l.runs.map { $0.tools.count { $0.failed } } == p.runs.map { $0.tools.count { $0.failed } })
        }
        #expect(labelled[1].transcript.pendingApproval?.callID == "a")
        #expect(labelled[3].runs.first?.tools.first?.failed == true)
    }

    /// A run that a waiting call splits says its intent once, at its start.
    @Test func aSplitRunSaysItsIntentOnce() throws {
        var log = Log()
        try log.apply("turn.start", ["id": "t1"])
        try log.say("Build and test.", phase: "commentary", calls: ["a", "b", "c"])
        try log.result("a")
        try log.wait("b")
        #expect(log.runs.count == 2)
        #expect(log.cards.map(\.call.id) == ["b"])
        #expect(log.intents("Build and test.") == 1)
        try log.decide("b")
        #expect(log.runs.count == 1)
        #expect(log.intents("Build and test.") == 1)
    }

    /// A labelled run has no phrase key, so its row never asks the model
    /// on the device; the same calls without a label do.
    @Test @MainActor
    func aLabelledRunAsksNothingOfTheDevice() async throws {
        func run(phase: String?, lastExit: Int = 0) throws -> Run {
            var log = Log()
            try log.apply("turn.start", ["id": "t1"])
            try log.say("Run the pairing tests.", phase: phase, calls: ["a", "b", "c"])
            for id in ["a", "b", "c"] {
                try log.result(id, exitCode: id == "c" ? lastExit : 0)
            }
            try log.say(lastExit == 0 ? "All three passed." : "Two passed, one failed.")
            return try #require(log.runs.first)
        }
        let labelled = try run(phase: "commentary")
        #expect(ToolDigest.key(of: labelled.tools, after: labelled.after, record: labelled.record, scope: "s") == nil)
        let plain = try run(phase: nil)
        #expect(ToolDigest.key(of: plain.tools, after: plain.after, record: plain.record, scope: "s") != nil)

        // and so the device's model gets no request for it.
        let engine = Counting()
        let summaries = ToolSummaries(engine: engine)
        if let digest = ToolDigest(labelled.tools, after: labelled.after, record: labelled.record, scope: "s") {
            _ = await summaries.phrase(for: digest)
        }
        let failed = try run(phase: nil, lastExit: 101)
        #expect(ToolDigest.key(of: failed.tools, after: failed.after, record: failed.record, scope: "s") == nil)
        if let digest = ToolDigest(failed.tools, after: failed.after, record: failed.record, scope: "s") {
            _ = await summaries.phrase(for: digest)
        }
        #expect(await engine.asked == 0)
        let digest = try #require(ToolDigest(plain.tools, after: plain.after, record: plain.record, scope: "s"))
        _ = await summaries.phrase(for: digest)
        #expect(await engine.asked == 1, "the control: an unlabelled run is asked about")
    }

    /// The label is what the model meant to do; how the calls went is
    /// still read from the calls.
    @Test func aLabelLeavesTheOutcomesAsTheyWere() throws {
        var log = Log()
        try log.apply("turn.start", ["id": "t1"])
        try log.say("Run the pairing tests.", phase: "commentary", calls: ["a", "b"])
        try log.result("a", failed: true)
        try log.result("b")
        let run = try #require(log.runs.first)
        #expect(run.tools.count { $0.failed || $0.interrupted } == 1)
        #expect(run.tools.map(\.status.isBackground) == [false, false])
        #expect(ToolSummary.describe(run.tools) == "Ran 2 commands")
    }
}

/// An engine that answers at once, and counts what it was asked.
private actor Counting: PhraseEngine {
    nonisolated let ready = true
    private(set) var asked = 0

    func phrase(for _: ToolDigest) async -> String? {
        asked += 1
        return nil
    }
}

@MainActor
@Test
func planFeedbackRetriesTheSameRevisionAndMessage() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    let id = try #require(model.send("Clarify the rollout", mode: .queue, planRevision: "version-1"))
    await receipts.settle(posts: 1)
    receipts.lose(id)
    while model.outgoing.first?.failure == nil {
        await Task.yield()
    }
    try model.retry(#require(model.outgoing.first))
    await receipts.settle(posts: 2)
    #expect(receipts.posted == [id, id])
    #expect(receipts.planRevisions == ["version-1", "version-1"])
    #expect(receipts.texts == ["Clarify the rollout", "Clarify the rollout"])
    receipts.deliver(id)
}
