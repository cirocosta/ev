@testable import EvKit
import Foundation
import Testing

/// Logs from before the server stopped asking for approval (#2437). They
/// must open and read well, and nothing in them waits on a person.
struct OldApprovalTests {
    // swiftlint:disable line_length
    /// Three shell calls: one approved, one denied, and one whose
    /// approval the log ends without a decision on.
    private static let log = #"""
    {"seq":1,"type":"session","session":{"id":"s","cwd":"/w","settings":{"model":"m","permissions":"ask"}}}
    {"seq":2,"type":"turn.start","turn_start":{"id":"t1"}}
    {"seq":3,"type":"message","message":{"role":"assistant","tool_calls":[{"id":"a","name":"shell","arguments":{"command":"make build"}}]}}
    {"seq":4,"type":"approval","approval":{"id":"ap-a","call_id":"a","tool":"shell","effect":"Runs make build"}}
    {"seq":5,"type":"decision","decision":{"approval":"ap-a","approved":true}}
    {"seq":6,"type":"message","message":{"role":"tool","tool_call_id":"a","text":"ok","facts":{"shell":{"exit_code":0}}}}
    {"seq":7,"type":"message","message":{"role":"assistant","tool_calls":[{"id":"b","name":"shell","arguments":{"command":"rm -r out"}}]}}
    {"seq":8,"type":"approval","approval":{"id":"ap-b","call_id":"b","tool":"shell","effect":"Runs rm -r out"}}
    {"seq":9,"type":"decision","decision":{"approval":"ap-b","approved":false,"reason":"not now"}}
    {"seq":10,"type":"message","message":{"role":"tool","tool_call_id":"b","text":"denied","failed":true}}
    {"seq":11,"type":"message","message":{"role":"assistant","tool_calls":[{"id":"c","name":"shell","arguments":{"command":"make push"}}]}}
    {"seq":12,"type":"approval","approval":{"id":"ap-c","call_id":"c","tool":"shell","effect":"Runs make push"}}
    """#
    // swiftlint:enable line_length

    private static func folded(_ more: [String] = []) throws -> Transcript {
        var transcript = Transcript()
        for line in log.split(separator: "\n").map(String.init) + more {
            try transcript.apply(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
        }
        return transcript
    }

    /// The calls of the feed's one run, as their lines read.
    private static func calls(_ transcript: Transcript) throws -> [ToolItem] {
        try #require(transcript.blocks.count {
            if case .work = $0 {
                true
            } else {
                false
            }
        } == 1)
        guard case let .work(_, run)? = transcript.blocks.first else { return [] }
        return run.tools
    }

    @Test func aDecidedAndAnUndecidedApprovalReadAsPlainLines() throws {
        let transcript = try Self.folded()
        let calls = try Self.calls(transcript)
        #expect(calls.map { ToolPresentation($0).verb } == ["Ran", "Denied: run", "Did not run"])
        #expect(calls.map { ToolPresentation($0).subject } == ["make build", "rm -r out", "make push"])
        // nothing spins for a call that never started.
        #expect(calls.map(\.isRunning) == [false, false, false])
        #expect(ToolSummary.describe(calls) == "Ran a command, 2 calls did not run")
        #expect(calls.map(ToolPresentation.headline) == [
            "Ran make build", "Denied: run rm -r out", "Did not run make push",
        ])
        #expect(ToolDigest.key(of: calls, after: "", scope: "s") == nil, "no phrase claims the work was done")
    }

    /// The end of the turn, as a server that restarted records it, leaves
    /// the lines as they were.
    @Test func anUndecidedApprovalReadsTheSameOnceTheTurnEnded() throws {
        let transcript = try Self.folded([
            #"{"seq":13,"type":"message","message":{"role":"tool","tool_call_id":"c","interrupted":true}}"#,
            #"{"seq":14,"type":"turn.end","turn_end":{"id":"t1","status":"interrupted"}}"#,
        ])
        #expect(try Self.calls(transcript).map { ToolPresentation($0).verb } == ["Ran", "Denied: run", "Did not run"])
        #expect(!transcript.isRunning)
    }

    /// Run, denied, never decided on, and approved but stopped each read
    /// apart, and a reconnect that repeats the records changes none.
    @Test func theOutcomesStayApartThroughAReconnect() throws {
        let made = #"{"id":"d","name":"shell","arguments":{"command":"make test"}}"#
        let stopped = [
            #"{"seq":13,"type":"message","message":{"role":"assistant","tool_calls":[\#(made)]}}"#,
            #"{"seq":14,"type":"approval","approval":{"id":"ap-d","call_id":"d","tool":"shell"}}"#,
            #"{"seq":15,"type":"decision","decision":{"approval":"ap-d","approved":true}}"#,
            #"{"seq":16,"type":"message","message":{"role":"tool","tool_call_id":"d","interrupted":true}}"#,
        ]
        var transcript = try Self.folded(stopped)
        let verbs = ["Ran", "Denied: run", "Did not run", "Attempted to run"]
        #expect(try Self.calls(transcript).map { ToolPresentation($0).verb } == verbs)
        for line in Self.log.split(separator: "\n").map(String.init) + stopped {
            try transcript.apply(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
        }
        #expect(try Self.calls(transcript).map { ToolPresentation($0).verb } == verbs)
    }

    // swiftlint:disable line_length
    @Test func aNestedCodemodeApprovalKeepsItsHistory() throws {
        let transcript = try Self.folded([
            #"{"seq":13,"type":"codemode.call","codemode_call":{"parent":"code","call":{"id":"nested","name":"write_file","arguments":{}}}}"#,
            #"{"seq":14,"type":"approval","approval":{"id":"ap-nested","call_id":"nested","tool":"write_file","effect":"Write notes.txt"}}"#,
            #"{"seq":15,"type":"decision","decision":{"approval":"ap-nested","approved":false}}"#,
        ])
        let call = try #require(try Self.calls(transcript).first { $0.call.id == "nested" })
        #expect(call.call.name == "write_file")
        #expect(ToolPresentation(call).subject == "Write notes.txt")
        #expect(!call.isRunning)
        #expect(ToolPresentation(call).verb.hasPrefix("Denied:"))
    }

    // swiftlint:enable line_length

    /// An approval relayed for a subagent's call names a call of the
    /// child's feed. The parent's own feed gets no row for it.
    @Test func aRelayedApprovalAddsNoRow() throws {
        let before = try Self.folded().items.count
        let after = try Self.folded([
            #"{"seq":13,"type":"approval","approval":{"id":"r","call_id":"x","tool":"shell","delegation":"d1"}}"#,
            #"{"seq":14,"type":"decision","decision":{"approval":"r","approved":true}}"#,
        ])
        #expect(after.items.count == before)
        #expect(after.cursor == 14)
    }

    /// A subagent that was never allowed to start does not read as one
    /// that did.
    @Test func aDeniedSubagentDidNotStart() throws {
        var transcript = Transcript()
        let made = #"{"id":"a","name":"subagent","arguments":{"task":"Check the docs"}}"#
        for line in [
            #"{"seq":1,"type":"message","message":{"role":"assistant","tool_calls":[\#(made)]}}"#,
            #"{"seq":2,"type":"approval","approval":{"id":"ap","call_id":"a","tool":"subagent"}}"#,
            #"{"seq":3,"type":"decision","decision":{"approval":"ap","approved":false}}"#,
        ] {
            try transcript.apply(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
        }
        let call = try #require(Self.calls(transcript).first)
        #expect(SubagentCall(call) == nil)
        #expect(ToolPresentation(call).verb == "Denied: schedule agent")
    }

    /// A server still lists a session left waiting on an approval as
    /// `approval` until it is first opened. It rests like any other.
    @Test func aSessionListedAsWaitingOnAnApprovalRests() throws {
        let line = #"{"id":"s","status":"approval","approval":{"id":"ap","call_id":"c","tool":"shell"}}"#
        let session = try JSONDecoder().decode(SessionInfo.self, from: Data(line.utf8))
        #expect(!session.needsAttention)
        #expect(!session.hasActiveTurn, "archiving it stops no turn")
    }

    /// What an old server left behind asks nothing: a notification of an
    /// approval raises no alert, and its link opens the session alone.
    @Test func anOldNoticeOrLinkAsksNothing() throws {
        let notice = #"{"id":"session/s","kind":"approval","state":"approval:x","target":{"session":"s"}}"#
        var fold = NoticeFold()
        for line in [
            #"{"type":"snapshot","notifications":[]}"#, #"{"type":"upsert","notification":\#(notice)}"#,
        ] {
            let frame = try #require(try NoticeFrame(line: Data(line.utf8)))
            #expect(fold.apply(frame).isEmpty)
        }
        let link = try #require(URL(string: "ev://session?machine=http://a.test:7448&id=s&approval=x"))
        let server = try #require(URL(string: "http://a.test:7448"))
        #expect(Launch(link: link) == .session(SessionLink(server: server, id: "s")))
    }
}
