@testable import EvKit
import Foundation
import Testing

/// The recorded session logs that the Rust protocol tests replay.
let fixtures = URL(fileURLWithPath: #filePath)
    .deletingLastPathComponent() // EvKitTests
    .deletingLastPathComponent() // Tests
    .deletingLastPathComponent() // EvKit
    .deletingLastPathComponent() // ios
    .deletingLastPathComponent() // apps
    .deletingLastPathComponent() // repo root
    .appendingPathComponent("crates/ev-protocol/tests/fixtures")

func events(_ name: String) throws -> [Event] {
    let text = try String(contentsOf: fixtures.appendingPathComponent(name), encoding: .utf8)
    return try text.split(separator: "\n").map { try JSONDecoder().decode(Event.self, from: Data($0.utf8)) }
}

func fold(_ name: String) throws -> Transcript {
    var t = Transcript()
    for e in try events(name) {
        t.apply(e)
    }
    return t
}

@Test func everyFixtureDecodes() throws {
    let names = try FileManager.default.contentsOfDirectory(atPath: fixtures.path).filter { $0.hasSuffix(".jsonl") }
    #expect(names.count > 10)
    for name in names {
        let all = try events(name)
        #expect(!all.isEmpty, "\(name)")
        #expect(all.allSatisfy { !$0.type.isEmpty }, "\(name)")
        _ = try fold(name)
    }
}

@Test func approvalIsDecidedAndToolGetsResult() throws {
    let t = try fold("approval.jsonl")
    #expect(t.pendingApproval == nil)
    #expect(!t.isRunning)
    let tools = t.items.compactMap {
        if case let .tool(x) = $0.kind {
            x
        } else {
            nil
        }
    }
    let approved = try #require(tools.first { $0.approval != nil })
    #expect(approved.approval?.tool == "subagent")
    #expect(approved.approved == true)
    #expect(approved.result != nil)
    #expect(approved.call.arguments["machine"]?.string == "xps")
}

@Test func questionsAreAnsweredOrWithdrawn() throws {
    let t = try fold("question.jsonl")
    let questions = t.items.compactMap {
        if case let .question(q) = $0.kind {
            q
        } else {
            nil
        }
    }
    #expect(questions.count == 2)
    #expect(questions[0].question.questions.first?.question == "Which framework?")
    #expect(questions[0].answer?.answers.map(\.options) == [[0], [0, 2]])
    #expect(questions[1].answer?.answers.isEmpty == true)
    #expect(questions[1].answer?.reason == "withdrawn")
    // the `ask` calls show as questions, not as tool rows.
    let tools = t.items.compactMap {
        if case let .tool(x) = $0.kind {
            x
        } else {
            nil
        }
    }
    #expect(!tools.contains { $0.call.name == "ask" })
    let ends = t.items.compactMap {
        if case let .turnEnd(summary) = $0.kind {
            summary.end.status
        } else {
            nil
        }
    }
    #expect(ends == ["done", "interrupted"])
}

@Test func replayedRecordsAreFoldedOnce() throws {
    var t = Transcript()
    let all = try events("multiturn.jsonl")
    for e in all {
        t.apply(e)
    }
    let count = t.items.count
    for e in all {
        t.apply(e)
    }
    #expect(t.items.count == count)
    #expect(t.cursor == all.last?.seq)
}

@Test func inputDuringTurnIsQueuedUntilDelivered() throws {
    func line(_ s: String) throws -> Event {
        try JSONDecoder().decode(Event.self, from: Data(s.utf8))
    }
    var t = Transcript()
    try t.apply(line(#"{"seq":1,"time":"2026-10-18T18:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#))
    try t
        .apply(
            line(
                #"{"seq":2,"time":"2026-10-18T18:00:01Z","type":"input","#
                    + #""input":{"id":"i1","text":"next","mode":"queue"}}"#
            )
        )
    #expect(t.queued.map(\.id) == ["i1"])
    try t
        .apply(
            line(#"{"seq":3,"time":"2026-10-18T18:00:02Z","type":"turn.end","turn_end":{"id":"t1","status":"done"}}"#)
        )
    try t.apply(line(#"{"seq":4,"time":"2026-10-18T18:00:03Z","type":"turn.start","turn_start":{"id":"t2"}}"#))
    try t
        .apply(
            line(
                #"{"seq":5,"time":"2026-10-18T18:00:04Z","type":"message","#
                    + #""message":{"role":"user","text":"next","input":"i1"}}"#
            )
        )
    #expect(t.queued.isEmpty)
    #expect(t.isRunning)
}

@Test func streamedTextFollowsByteOffsets() {
    var s = Streamed()
    let first = s.generation
    func extend(_ offset: Int, _ delta: String) -> Bool {
        s.extend(TextDelta(turn: "t", offset: offset, delta: delta))
    }
    #expect(extend(0, "héllo"))
    // "é" is two bytes, so "llo" starts at byte 3. an overlap that ends
    // where we already are adds nothing.
    #expect(!extend(3, "llo"))
    #expect(extend(3, "llo wörld"))
    #expect(s.text == "héllo wörld")
    // a frame past the end marks a gap and holds the text.
    #expect(!extend(100, "x"))
    #expect(s.gap)
    #expect(s.text == "héllo wörld")
    // added to, the text kept its name; replaced, or made anew, it has
    // another: a parse that trusted it to grow starts over.
    #expect(s.generation == first)
    s.clear()
    #expect(s.generation != first && Streamed().generation != s.generation)
}

@Test func liveFrameSetsTextAndController() throws {
    let e = try JSONDecoder().decode(
        Event.self,
        from: Data((
            #"{"time":"2026-10-18T18:00:00Z","type":"live","#
                + #""live":{"controller":"ev-1","status":{"activity":"responding"},"text":"partial"}}"#
        ).utf8)
    )
    var t = Transcript()
    t.apply(e)
    #expect(t.controller == "ev-1")
    #expect(t.activity == "responding")
    #expect(t.streamed.text == "partial")
}

@Test func serverTimesParse() {
    #expect(EvTime.parse("2026-10-18T17:54:45.17252+02:00") != nil)
    #expect(EvTime.parse("2026-10-18T18:00:00.000000+02:00") != nil)
    #expect(EvTime.parse("2026-10-18T18:00:00Z") != nil)
}

@Test func shellVerbsClaimOnlyWhatTheResultShows() throws {
    func tool(_ result: String?, _ recorded: ToolStatus? = nil) throws -> ToolItem {
        let call = try JSONDecoder().decode(
            ToolCall.self,
            from: Data(#"{"id":"c","name":"shell","arguments":{"command":"sleep 120"}}"#.utf8)
        )
        var t = ToolItem(call: call)
        t.result = result
        t.recorded = recorded
        return t
    }
    // recorded when a turn was interrupted while `sleep 120` ran.
    let started = try tool(
        #"{"exit_code":null,"id":"sh5","output":"","running":true}"#, ToolStatus(exitCode: nil, isBackground: true)
    )
    #expect(started.isBackground)
    #expect(ToolPresentation(started).verb == "Started")
    let ran = try tool(
        #"{"exit_code":1,"id":"sh1","output":"x","running":false}"#, ToolStatus(exitCode: 1, isBackground: false)
    )
    #expect(ToolPresentation(ran).verb == "Ran")
    #expect(try ToolPresentation(tool("done")).verb == "Requested command")
    #expect(try ToolPresentation(tool(nil)).verb == "Running")
}

@Test func toolOutcomeReadsAResultOnce() {
    let shell = ToolOutcome(#"{"exit_code":2,"id":"sh1","output":"boom","running":false}"#)
    #expect(shell.output == "boom")
    #expect(shell.exitCode == 2)
    #expect(!shell.isBackground)
    let background = ToolOutcome(#"{"exit_code":null,"id":"sh5","running":true}"#)
    #expect(background.output == "")
    #expect(background.exitCode == nil)
    #expect(background.isBackground)
    // json that is not a shell observation reads as written.
    let file = #"{"exit_code":0,"name":"x"}"#
    #expect(ToolOutcome(file).output == file)
    #expect(ToolOutcome(file).exitCode == 0)
    for text in ["{not json", "plain"] {
        #expect(ToolOutcome(text).output == text)
        #expect(ToolOutcome(text).exitCode == nil)
        #expect(!ToolOutcome(text).isBackground)
    }
    #expect(ToolOutcome(nil).output == nil)
}

@Test func toolRunsFoldIntoOneSummary() throws {
    let t = try fold("multiturn.jsonl")
    let groups = t.blocks.compactMap {
        if case let .work(_, run) = $0 {
            run.tools
        } else {
            nil
        }
    }
    #expect(!groups.isEmpty)
    // no tool row is left outside a group unless it waits for a decision.
    #expect(!t.blocks.contains {
        if case let .item(i) = $0, case .tool = i.kind {
            true
        } else {
            false
        }
    })
    let shells = groups.flatMap(\.self).filter { $0.call.name == "shell" }.count
    let summary = ToolSummary.describe(groups.flatMap(\.self))
    #expect(summary.hasPrefix(shells == 1 ? "Ran a command" : "Ran \(shells) commands"))
}

@Test func waitingCallStandsAlone() throws {
    var t = Transcript()
    for e in try events("approval.jsonl").prefix(6) {
        t.apply(e)
    }
    #expect(t.pendingApproval != nil)
    #expect(t.blocks.contains {
        if case let .item(i) = $0, case let .tool(tool) = i.kind {
            tool.awaitsDecision
        } else {
            false
        }
    })
}

@Test func inputsStayQueuedUntilDelivered() throws {
    // two inputs arrive while idle; the first turn delivers only in1.
    let all = try events("edge.jsonl")
    var t = Transcript()
    for e in all.prefix(4) {
        t.apply(e)
    }
    #expect(t.queued.map(\.id) == ["in1", "in2"])
    t.apply(all[4])
    #expect(t.queued.map(\.id) == ["in2"])
}

@Test func turnSummaryTimesTheTurnAndCountsEdits() throws {
    let t = try fold("multiturn.jsonl")
    let summaries = t.items.compactMap {
        if case let .turnEnd(s) = $0.kind {
            s
        } else {
            nil
        }
    }
    let first = try #require(summaries.first)
    #expect((first.seconds ?? 0) > 0)
    #expect(first.editedFiles == 0)
}

@Test func onlyConfirmedEditsCount() throws {
    func line(_ s: String) throws -> Event {
        try JSONDecoder().decode(Event.self, from: Data(s.utf8))
    }
    let call = { (id: String) in
        #"{"seq":0,"time":"2026-10-18T18:00:01Z","type":"message","message":{"role":"assistant","tool_calls":"#
            + #"[{"id":"\#(id)","name":"edit_file","arguments":{"path":"x"}}]}}"#
    }
    let result = { (id: String, extra: String) in
        #"{"seq":0,"time":"2026-10-18T18:00:02Z","type":"message","message":{"role":"tool","tool_call_id":"\#(id)","#
            + #""text":"ok"\#(extra)}}"#
    }
    var lines = [#"{"seq":1,"time":"2026-10-18T18:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#]
    lines += [call("denied"), result("denied", #","failed":true"#)]
    lines += [call("failed"), result("failed", #","failed":true,"facts":{"edit":{"path":"x"}}"#)]
    lines += [call("a"), result("a", #","facts":{"edit":{"path":"x"}}"#)]
    lines += [call("b"), result("b", #","facts":{"edit":{"path":"x"}}"#)]
    lines.append(#"{"seq":0,"time":"2026-10-18T18:00:09Z","type":"turn.end","turn_end":{"id":"t","status":"done"}}"#)
    var t = Transcript()
    for (i, text) in lines.enumerated() {
        var e = try line(text)
        e.seq = UInt64(i + 1)
        t.apply(e)
    }
    let summary = try #require(t.items.compactMap {
        if case let .turnEnd(s) = $0.kind {
            s
        } else {
            nil
        }
    }.first)
    // one denied, one failed, two successful edits of the same file.
    #expect(summary.editedFiles == 1)
}

/// Folds wire lines given as (type, payload key, payload json).
func folded(_ lines: [String]) throws -> Transcript {
    var t = Transcript()
    for (i, line) in lines.enumerated() {
        let json = #"{"seq":\#(i + 1),"time":"2026-11-22T10:00:0\#(i % 10)Z",\#(line)}"#
        try t.apply(JSONDecoder().decode(Event.self, from: Data(json.utf8)))
    }
    return t
}

private func input(_ id: String) -> String {
    #""type":"input","input":{"id":"\#(id)","text":"said","mode":"queue"}"#
}

func taken(_ id: String) -> String {
    #""type":"message","message":{"role":"user","text":"said","input":"\#(id)"}"#
}

private func says(_ text: String) -> String {
    #""type":"message","message":{"role":"assistant","text":"\#(text)"}"#
}

private func starts(_ turn: String) -> String {
    #""type":"turn.start","turn_start":{"id":"\#(turn)"}"#
}

private func ends(_ turn: String, _ status: String = "done") -> String {
    #""type":"turn.end","turn_end":{"id":"\#(turn)","status":"\#(status)"}"#
}

@Test func aReplyIsTheProseOfTheTurnThatTookTheInput() throws {
    // b is recorded while turn one still answers a, and waits for turn two.
    let lines = [
        input("a"), starts("1"), taken("a"), says("first answer"), input("b"), ends("1"),
        starts("2"), taken("b"), says("thinking aloud"), says("second answer"), ends("2"),
    ]
    #expect(try folded(lines).reply(toInput: "a") == .text("first answer"))
    #expect(try folded(lines).reply(toInput: "b") == .text("second answer"))
    // while its turn runs, and before it is taken, there is no reply yet.
    #expect(try folded(Array(lines.prefix(6))).reply(toInput: "b") == .pending)
    #expect(try folded(Array(lines.prefix(9))).reply(toInput: "b") == .pending)
    #expect(try folded(lines).reply(toInput: "never sent") == .pending)
}

@Test func anEarlierAnswerIsNeverTheReply() throws {
    // turn two takes b and ends interrupted, or with no prose: the answer
    // to a, the last prose in the feed, is not the reply to b.
    let before = [
        input("a"),
        starts("1"),
        taken("a"),
        says("first answer"),
        ends("1"),
        input("b"),
        starts("2"),
        taken("b"),
    ]
    #expect(try folded(before + [ends("2", "interrupted")]).reply(toInput: "b") == InputReply.none)
    #expect(try folded(before + [says("half an ans"), ends("2", "error")]).reply(toInput: "b") == InputReply.none)
    #expect(try folded(before + [ends("2")]).reply(toInput: "b") == InputReply.none)
}

@Test func aTurnsAnswerIsItsLastProse() throws {
    let lines = [
        input("a"), starts("1"), taken("a"), says("thinking aloud"), says("first answer"), ends("1"),
        input("b"), starts("2"), taken("b"), ends("2"),
    ]
    let answers = try folded(lines).items.compactMap { item -> String?? in
        if case let .turnEnd(summary) = item.kind {
            summary.answer
        } else {
            nil
        }
    }
    // a turn that wrote nothing has no answer, least of all an earlier one.
    #expect(answers == ["first answer", nil])
}

@Test func aDeliveredMessageKnowsItsRecord() throws {
    // a fork is cut at the record that delivered a message, not at the
    // record that queued it.
    let transcript = try folded([input("a"), starts("1"), taken("a"), says("answer"), ends("1")])
    guard case let .user(user) = transcript.items[0].kind else {
        Issue.record("the first item is not the message")
        return
    }
    #expect(user.messageSeq == 3)
    #expect(transcript.items.first { $0.id.hasPrefix("msg-") }?.seq == 4)
}

private func call(
    _ id: String, _ name: String, _ arguments: String, result: String? = "ok", exit: Int? = nil
) throws -> ToolItem {
    let json = #"{"id":"\#(id)","name":"\#(name)","arguments":\#(arguments)}"#
    var tool = try ToolItem(call: JSONDecoder().decode(ToolCall.self, from: Data(json.utf8)))
    tool.result = result
    tool.recorded = exit.map { ToolStatus(exitCode: $0, isBackground: false) }
    return tool
}

/// A settled run that something follows is given to the model as the
/// calls worth a line and what the agent said next; a short run, one
/// still at work, or one nothing follows yet is not given.
@Test func aSettledRunBecomesLinesForTheModel() throws {
    let run = try [
        call("a", "read_file", #"{"path":"/work/ev/apps/ios/EvKit/Sources/EvKit/Client.swift"}"#),
        call("p", "plan", #"{"title":"Fix the client"}"#),
        call(
            "b",
            "shell",
            #"{"command":"make test | tail -3 || true && pwd; echo done"}"#,
            result: #"{"exit_code":2,"id":"sh1","output":"x","running":false}"#,
            exit: 2
        ),
        call("c", "edit_file", #"{"path":"/work/ev/apps/ios/EvKit/Sources/EvKit/Client.swift"}"#),
        call(
            "d",
            "shell",
            #"{"command":"make test alpha beta gamma delta epsilon zeta"}"#,
            result: #"{"exit_code":0,"id":"sh2","output":"","running":false}"#,
            exit: 0
        ),
    ]
    let digest = try #require(ToolDigest(run, after: "The  client\nnow retries.", scope: "s"))
    #expect(digest.key == "s a-d-5")
    // the plan is the agent's bookkeeping; a pipeline is its first command.
    #expect(digest.lines == [
        "Read EvKit/Client.swift",
        "Ran make test (exit 2)",
        "Edited EvKit/Client.swift",
        "Ran make test alpha beta gamma delta",
    ])
    #expect(digest.after == "The client now retries.")
    #expect(digest.prompt.hasSuffix("What the agent said afterwards: The client now retries.\n\nAnswer:"))
    #expect(ToolDigest(run, after: "", scope: "s").map(\.prompt)?.contains("afterwards: (nothing)") == true)
    // nothing follows the run yet: its account is still to come.
    #expect(ToolDigest(run, after: nil, scope: "s") == nil)
    #expect(ToolDigest(Array(run.prefix(2)), after: "", scope: "s") == nil)
    #expect(try ToolDigest(run + [call("e", "shell", #"{"command":"sleep 9"}"#, result: nil)], after: "", scope: "s") ==
        nil)

    // a long run is its start and its end; the same call repeated reads once.
    let long = try (0 ..< 200).map { try call("n\($0)", "read_file", #"{"path":"/a/f\#($0 / 2).swift"}"#) }
    let lines = try #require(ToolDigest(long, after: "", scope: "s")).lines
    #expect(lines.count == 10)
    #expect(lines.first == "Read a/f0.swift")
    #expect(lines.last == "Read a/f99.swift")
}

/// Only a short phrase is kept of what the model answers.
@Test func onlyAPhraseIsKeptOfTheAnswer() {
    #expect(ToolDigest
        .clean("\"fixed the failing pair test in pair.rs.\"\n\nMore.") == "Fixed the failing pair test in pair.rs")
    #expect(ToolDigest.clean("Found the `agi-gh-review-pr` skill") == "Found the agi-gh-review-pr skill")
    #expect(ToolDigest.clean("") == nil)
    #expect(ToolDigest.clean("Done") == nil)
    #expect(ToolDigest.clean("I'm sorry, I can't help with that") == nil)
    #expect(ToolDigest.clean("Read the file. Then ran the tests") == nil)
    #expect(ToolDigest.clean(String(repeating: "word ", count: 30)) == nil)
}

/// What the model on an iPhone 16 said of three real runs, and which of
/// it is kept: a phrase that names nothing of its run is not.
@Test func aPhraseThatNamesNothingIsNotKept() {
    let looked = ToolDigest(key: "a", lines: [
        "Ran git status --short", "Ran git diff main...HEAD --stat", "Read SessionDetail/FeedRows.swift",
        "Read SessionDetail/FeedLines.swift", "Searched ToolSummary", "Read EvKit/ToolPresentation.swift",
    ])
    #expect(!looked.names("Checked code changes"))
    #expect(looked.names("Read how FeedRows shows tool summaries"))
    let fixed = ToolDigest(key: "b", lines: [
        "Edited src/pair.rs", "Ran cargo fmt", "Ran cargo test -p ev-cli pair (exit 101)",
        "Edited src/pair.rs", "Ran cargo test -p ev-cli pair",
    ])
    #expect(fixed.names("Code review: fixed test failure"))
    let reviewed = ToolDigest(key: "c", lines: ["Ran gh pr diff 1267", "Read SessionDetail/SessionView.swift"])
    #expect(reviewed.names("Checked SessionView.swift"))
    // a verb the lines begin with is not what they acted on.
    #expect(!reviewed.names("Read and ran things"))
    // what the agent said counts as much as what the calls acted on.
    let said = ToolDigest(key: "d", lines: ["Ran git push"], after: "Opened draft PR #1288 against main.")
    #expect(said.names("Created a draft PR"))
    #expect(!said.names("Checked the code for errors"))
}

/// The fold says what it changed: rows for a record that adds or edits an
/// item, text for a frame that moves the streamed text, nothing for a
/// setting, a ping, an event this app does not know, or a record already
/// held (#1291, #1294).
@Test func theFoldSaysWhatItChanged() throws {
    func event(_ s: String) throws -> Event {
        try JSONDecoder().decode(Event.self, from: Data(s.utf8))
    }
    var t = Transcript()
    let start = try event(#"{"seq":1,"type":"turn.start","turn_start":{"id":"t1"}}"#)
    #expect(t.apply(start) == [])
    #expect(try t.apply(event(#"{"type":"text","text":{"turn":"t1","offset":0,"delta":"Hel"}}"#)) == .text)
    // the same frame again moves nothing; the next one does.
    #expect(try t.apply(event(#"{"type":"text","text":{"turn":"t1","offset":0,"delta":"Hel"}}"#)) == [])
    #expect(try t.apply(event(#"{"type":"text","text":{"turn":"t1","offset":3,"delta":"lo"}}"#)) == .text)
    #expect(t.streamed.text == "Hello")
    #expect(try t.apply(event(#"{"type":"ping"}"#)) == [])
    #expect(try t.apply(event(#"{"seq":2,"type":"settings","settings":{"model":"m"}}"#)) == [])
    #expect(try t.apply(event(#"{"seq":3,"type":"something.new"}"#)) == [])
    let before = t.items.count
    // the answer is a row, and clears the text it was streamed as.
    let message = try event(#"{"seq":4,"type":"message","message":{"role":"assistant","text":"Hello"}}"#)
    #expect(t.apply(message) == [.rows, .text])
    #expect(t.items.count == before + 1)
    // a record already held changes nothing.
    #expect(t.apply(message) == [])
    #expect(try t.apply(event(#"{"seq":5,"type":"turn.end","turn_end":{"id":"t1","status":"done"}}"#)) == .rows)
}

/// A record that changes no item says so, and the rows are not made
/// again for it: a child's relayed messages, which advance the cursor
/// and belong to the child's feed, and a decision, an answer, a discard
/// or a result for nothing the feed holds.
@Test func aRecordThatTouchesNoItemChangesNoRow() throws {
    var t = try folded([starts("t1"), says("one"), says("two"), ends("t1")])
    let before = t.items.count
    let ignored = [
        #""type":"message","message":{"role":"assistant","text":"child","delegation":"d1"}"#,
        #""type":"message","message":{"role":"user","text":"child","input":"x","delegation":"d1"}"#,
        #""type":"message","message":{"role":"tool","text":"ok","tool_call_id":"c9","delegation":"d1"}"#,
        #""type":"message","message":{"role":"tool","text":"ok","tool_call_id":"nowhere"}"#,
        #""type":"decision","decision":{"approval":"nowhere","approved":true}"#,
        #""type":"answer","answer":{"question":"nowhere","answers":[]}"#,
        #""type":"discard","discard":{"input":"nowhere","reason":"gone"}"#,
    ]
    for (i, line) in ignored.enumerated() {
        let seq = t.cursor + 1
        let json = #"{"seq":\#(seq),"time":"2026-11-22T10:00:0\#(i)Z",\#(line)}"#
        let change = try t.apply(JSONDecoder().decode(Event.self, from: Data(json.utf8)))
        #expect(!change.contains(.rows), "\(line)")
        #expect(t.touched == nil)
        #expect(t.cursor == seq)
    }
    #expect(t.items.count == before)
    // a record that does change one still says so.
    let json = #"{"seq":\#(t.cursor + 1),"time":"2026-11-22T10:00:09Z",\#(says("three"))}"#
    #expect(try t.apply(JSONDecoder().decode(Event.self, from: Data(json.utf8))).contains(.rows))
}

/// A failure can be tried again only where the session stopped at it:
/// not while its turn still ran, and not once something came after.
@Test func onlyTheFailureASessionStoppedAtCanBeTriedAgain() throws {
    func line(_ s: String) throws -> Event {
        try JSONDecoder().decode(Event.self, from: Data(s.utf8))
    }
    var t = Transcript()
    try t.apply(line(#"{"seq":1,"time":"2026-10-18T18:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#))
    #expect(t.failedLast == nil)
    try t.apply(line(
        #"{"seq":2,"time":"2026-10-18T18:00:01Z","type":"turn.end","#
            + #""turn_end":{"id":"t1","status":"error","error":"provider (server_is_overloaded)"}}"#
    ))
    #expect(t.failedLast == "t1")
    // tried again: the next turn runs, and then ends well.
    try t.apply(line(#"{"seq":3,"time":"2026-10-18T18:00:02Z","type":"turn.start","turn_start":{"id":"t2"}}"#))
    #expect(t.failedLast == nil)
    try t.apply(
        line(#"{"seq":4,"time":"2026-10-18T18:00:03Z","type":"turn.end","turn_end":{"id":"t2","status":"done"}}"#)
    )
    #expect(t.failedLast == nil)
}

/// Work already waiting is the next try: a failure with an input queued
/// behind it offers no other, whoever queued it (#1389).
@Test func aFailureWithWorkWaitingBehindItIsNotTriedAgain() throws {
    func line(_ s: String) throws -> Event {
        try JSONDecoder().decode(Event.self, from: Data(s.utf8))
    }
    let failed = #"{"seq":3,"time":"2026-10-18T18:00:02Z","type":"turn.end","#
        + #""turn_end":{"id":"t1","status":"error","error":"provider (server_is_overloaded)"}}"#
    var t = Transcript()
    try t.apply(line(#"{"seq":1,"time":"2026-10-18T18:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#))
    // another client queues work while the turn runs.
    try t.apply(line(
        #"{"seq":2,"time":"2026-10-18T18:00:01Z","type":"input","input":{"id":"i1","text":"next","mode":"queue"}}"#
    ))
    try t.apply(line(failed))
    #expect(t.waiting == 1 && t.failedLast == nil)
    // withdrawn while the failure stands: now the failure can be tried.
    try t.apply(line(#"{"seq":4,"time":"2026-10-18T18:00:03Z","type":"discard","discard":{"input":"i1"}}"#))
    #expect(t.waiting == 0 && t.failedLast == "t1")
}
