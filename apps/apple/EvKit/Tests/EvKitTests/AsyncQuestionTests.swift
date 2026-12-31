@testable import EvKit
import Foundation
import Testing

// nonblocking questions (#1890): the card folds from the journal as the
// owner folds it, and each operation's body is exactly the owner's.

private let q = "13d3c70d30e554616cf12dfcdfa3d35f"
private let op = "b0c4fab06225412cb583060ad4a9bc4e"
private let attempt = "0ba0dd05f3165caa1d3ff51658c66348"

private let turnStart = #""type":"turn.start","turn_start":{"id":"t1"}"#
private let askCall = #""type":"message","message":{"role":"assistant","phase":"commentary","text":"Asking.","#
    + #""tool_calls":[{"id":"c1","name":"ask_async","arguments":{"questions":[{"question":"Who?"}]}}]}"#
private let posted = #""type":"question.async","async_question":{"kind":"posted","id":"\#(q)","turn":"t1","#
    + #""call_id":"c1","questions":[{"question":"Who is the audience?","options":[{"title":"Users"},"#
    + #"{"title":"Maintainers","recommended":true}]}]}"#
private let askResult = #""type":"message","message":{"role":"tool","tool_call_id":"c1","#
    + #""text":"{\"status\":\"posted\",\"question_id\":\"\#(q)\"}"}"#
private let kept = #""type":"message","message":{"role":"assistant","text":"Drafting meanwhile."}"#
private func turnEnd(_ status: String = "done") -> String {
    #""type":"turn.end","turn_end":{"id":"t1","status":"\#(status)"}"#
}

private let reply = #""type":"question.async","async_question":{"kind":"operation","question":"\#(q)","#
    + #""operation_id":"\#(op)","action":{"action":"reply","answers":[{"options":[1]}]},"input":"\#(attempt)"}"#
private let taken = #""type":"message","message":{"role":"user","input":"\#(attempt)","#
    + #""async_answer":{"question":"\#(q)","answer":"\#(op)"},"text":"Reply to EV async question"}"#

private func card(_ t: Transcript) throws -> AsyncQuestionItem {
    try #require(t.cards.card(q, in: t.items))
}

@Test func aPostedCardIsAFeedItemAndNotATool() throws {
    let t = try folded([turnStart, askCall, posted, askResult, kept, turnEnd()])
    let c = try card(t)
    #expect(c.status == .open)
    #expect(c.post.questions.first?.question == "Who is the audience?")
    #expect(c.post.questions.first?.options.last?.recommended == true)
    #expect(t.cards.waiting == [q])
    // the card stands for the call: no tool row, and the commentary that
    // only asked stays prose rather than a run's label.
    #expect(!t.items.contains {
        if case .tool = $0.kind {
            true
        } else {
            false
        }
    })
    #expect(t.items.contains { $0.id == AsyncCards.itemID(q) })
    // not the blocking question: nothing waits, and the turn ended.
    #expect(t.pendingQuestion == nil)
    #expect(!t.isRunning)
}

@Test func aReplyQueuesThenIsJournaledWhenTaken() throws {
    var t = try folded([turnStart, askCall, posted, askResult, turnEnd(), reply])
    var c = try card(t)
    #expect(c.status == .replyQueued)
    #expect(c.answers == [Reply(options: [1])])
    #expect(c.attempt == attempt)
    #expect(t.waiting == 1)
    #expect(t.cards.waiting.isEmpty)
    t = try folded([
        turnStart,
        askCall,
        posted,
        askResult,
        turnEnd(),
        reply,
        #""type":"turn.start","turn_start":{"id":"t2"}"#,
        taken,
        #""type":"turn.end","turn_end":{"id":"t2","status":"done"}"#,
    ])
    c = try card(t)
    #expect(c.status == .journaled)
    #expect(!c.deliveryUncertain)
    #expect(t.waiting == 0)
    // the answer shows on its card, not as a second bubble.
    #expect(!t.items.contains {
        if case .user = $0.kind {
            true
        } else {
            false
        }
    })
}

@Test func theCardAttributesOnlyTheReplyThatSuppliedItsAnswers() throws {
    let delegated = #"""
    "type":"question.async","async_question":{"kind":"operation","question":"\#(q)","operation_id":"\#(op)",
    "action":{"action":"reply","answers":[{"options":[1]}]},"input":"\#(attempt)",
    "origin":"delegated/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}
    """#
    #expect(try card(folded([posted, reply])).fromAssistant == false)
    #expect(try card(folded([posted, delegated, taken])).fromAssistant)
}

@Test func aBlockingAnswerKeepsItsDelegatedJournalMarker() throws {
    let t = try folded([
        #""type":"question","question":{"id":"q1","questions":[{"question":"Who?"}]}"#,
        #"""
        "type":"answer","answer":{"question":"q1","answers":[{"text":"Maintainers"}],
        "delegated":{"session":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","incarnation":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}
        """#,
    ])
    guard case let .question(item)? = t.items.last?.kind else {
        Issue.record("Expected a question row")
        return
    }
    #expect(item.answer?.fromAssistant == true)
    #expect(item.answer?.answers.first?.text == "Maintainers")
}

@Test func aFailedTakingTurnLeavesDeliveryUncertain() throws {
    let t = try folded([
        turnStart,
        askCall,
        posted,
        turnEnd(),
        reply,
        #""type":"turn.start","turn_start":{"id":"t2"}"#,
        taken,
        #""type":"turn.end","turn_end":{"id":"t2","status":"error"}"#,
    ])
    let c = try card(t)
    #expect(c.status == .journaled)
    #expect(c.deliveryUncertain)
}

@Test func everyReplyAFailedTurnTakesIsDeliveryUncertain() throws {
    let second = String(repeating: "a", count: 32)
    let third = String(repeating: "d", count: 32)
    func cardLine(_ line: String, id: String, operation: String, input: String, call: String) -> String {
        line.replacingOccurrences(of: q, with: id)
            .replacingOccurrences(of: op, with: String(repeating: operation, count: 32))
            .replacingOccurrences(of: attempt, with: String(repeating: input, count: 32))
            .replacingOccurrences(of: "\"c1\"", with: call)
    }
    func secondCard(_ line: String) -> String {
        cardLine(line, id: second, operation: "b", input: "c", call: "\"c2\"")
    }
    func thirdCard(_ line: String) -> String {
        cardLine(line, id: third, operation: "e", input: "f", call: "\"c3\"")
    }
    let records = [
        turnStart, askCall, posted, askResult, secondCard(askCall), secondCard(posted),
        secondCard(askResult), thirdCard(askCall), thirdCard(posted), thirdCard(askResult),
        reply, taken, secondCard(reply), secondCard(taken), thirdCard(reply),
    ]
    for status in ["done", "error"] {
        var t = try folded(records)
        let firstCard = try #require(t.items.firstIndex { $0.id == AsyncCards.itemID(q) })
        let end = try JSONDecoder().decode(Event.self, from: Data(#"{"seq":99,"time":"",\#(turnEnd(status))}"#.utf8))
        let change = t.apply(end)
        for id in [q, second] {
            let card = try #require(t.cards.card(id, in: t.items))
            #expect(card.status == .journaled)
            #expect(card.deliveryUncertain == (status == "error"), "every taken reply follows the turn result")
        }
        let waiting = try #require(t.cards.card(third, in: t.items))
        #expect(waiting.status == .replyQueued)
        #expect(!waiting.deliveryUncertain, "a reply not taken by this turn is unchanged")
        #expect(t.waiting == 1)
        if status == "error" {
            #expect(change.contains(.rows))
            #expect(t.touched == firstCard, "the earliest affected card must be invalidated")
        } else {
            // Ending another turn must not mark the previous successful replies uncertain.
            for (seq, line) in [
                (100, #""type":"turn.start","turn_start":{"id":"t2"}"#),
                (101, #""type":"turn.end","turn_end":{"id":"t2","status":"error"}"#),
            ] {
                try t.apply(JSONDecoder().decode(Event.self, from: Data(#"{"seq":\#(seq),"time":"",\#(line)}"#.utf8)))
            }
            for id in [q, second] {
                #expect(t.cards.card(id, in: t.items)?.deliveryUncertain == false)
            }
        }
    }
}

@Test func anInterruptedReplyWaitsForResumeAndResumeQueuesAgain() throws {
    let interrupted = #""type":"question.async","async_question":{"kind":"interrupted","input":"\#(attempt)","#
        + #""reason":"owner restarted"}"#
    var t = try folded([turnStart, askCall, posted, turnEnd(), reply, interrupted])
    var c = try card(t)
    #expect(c.status == .deliveryInterrupted)
    #expect(c.attempt == attempt)
    #expect(t.waiting == 0)
    #expect(t.cards.waiting == [q])
    let resumed = "fe2ffd5daafd50cc9f1a7eff8592f2ea"
    let resume = #""type":"question.async","async_question":{"kind":"operation","question":"\#(q)","#
        + #""operation_id":"d423a8a96d67472f8bf406bdf437245b","#
        + #""action":{"action":"resume","interrupted_input":"\#(attempt)"},"input":"\#(resumed)"}"#
    t = try folded([turnStart, askCall, posted, turnEnd(), reply, interrupted, resume])
    c = try card(t)
    #expect(c.status == .replyQueued)
    #expect(c.attempt == resumed)
    // the answer accepted first stays the card's answer.
    #expect(c.answers == [Reply(options: [1])])
}

@Test func closeAndDiscardAndSessionCloseEndACard() throws {
    let close = #""type":"question.async","async_question":{"kind":"operation","question":"\#(q)","#
        + #""operation_id":"\#(op)","action":{"action":"close"}}"#
    var t = try folded([turnStart, askCall, posted, turnEnd(), close])
    #expect(try card(t).status == .closed)
    #expect(t.cards.waiting.isEmpty)

    let discard = #""type":"discard","discard":{"input":"\#(attempt)","reason":"withdrawn"}"#
    t = try folded([turnStart, askCall, posted, turnEnd(), reply, discard])
    #expect(try card(t).status == .closed)
    #expect(t.waiting == 0)

    t = try folded([turnStart, askCall, posted, turnEnd(), #""type":"close","close":{}"#])
    #expect(try card(t).status == .closed)
    #expect(t.cards.waiting.isEmpty)
}

@Test func aReplayedRecordChangesNothingTwice() throws {
    var t = Transcript()
    let lines = [turnStart, askCall, posted, turnEnd(), reply]
    let events = try lines.enumerated().map { i, line in
        try JSONDecoder().decode(Event.self, from: Data(#"{"seq":\#(i + 1),"time":"",\#(line)}"#.utf8))
    }
    events.forEach { t.apply($0) }
    events.forEach { t.apply($0) }
    #expect(t.waiting == 1)
    #expect(try card(t).status == .replyQueued)
}

@Test func onlyTheChangedCardIsTouched() throws {
    var t = try folded([turnStart, askCall, posted, askResult, kept, turnEnd()])
    let at = try #require(t.items.firstIndex { $0.id == AsyncCards.itemID(q) })
    let json = #"{"seq":99,"time":"",\#(reply)}"#
    let change = try t.apply(JSONDecoder().decode(Event.self, from: Data(json.utf8)))
    #expect(change.contains(.rows))
    #expect(t.touched == at)
}

@Test func operationBodiesMatchTheWire() throws {
    let target = AsyncTarget(
        owner: .init(serverID: "srv", accountID: "acct"), session: "s1", lineage: "l1", question: q
    )
    func body(_ r: AsyncRequest) throws -> JSONValue {
        try JSONDecoder().decode(JSONValue.self, from: JSONEncoder().encode(r))
    }
    let targetJSON: JSONValue = .object([
        "owner": .object(["server_id": .string("srv"), "account_id": .string("acct")]),
        "session": .string("s1"), "lineage": .string("l1"), "question": .string(q),
    ])
    #expect(try body(AsyncRequest(target: target, operationID: op, action: .reply([
        Reply.async(chosen: [], note: "  release managers \n"), Reply.async(chosen: [2, 0], note: "ignored"),
    ]))) == .object([
        "target": targetJSON, "operation_id": .string(op),
        "action": .object(["action": .string("reply"), "answers": .array([
            .object(["text": .string("release managers")]),
            .object(["options": .array([.number(0), .number(2)])]),
        ])]),
    ]))
    #expect(try body(AsyncRequest(
        target: target, operationID: op, action: .resume(interruptedInput: attempt), takeControl: true
    )) == .object([
        "target": targetJSON, "operation_id": .string(op), "take_control": .bool(true),
        "action": .object(["action": .string("resume"), "interrupted_input": .string(attempt)]),
    ]))
    #expect(try body(AsyncRequest(target: target, operationID: op, action: .close)) == .object([
        "target": targetJSON, "operation_id": .string(op), "action": .object(["action": .string("close")]),
    ]))
    // kept on disk and read back, the request is the same bytes.
    let r = AsyncRequest(target: target, operationID: op, action: .reply([Reply(text: "x")]), takeControl: true)
    #expect(try JSONDecoder().decode(AsyncRequest.self, from: JSONEncoder().encode(r)) == r)
}

@Test func aDetailAndReceiptDecode() throws {
    let detail = #"{"target":{"owner":{"server_id":"srv","account_id":"acct"},"session":"s1","lineage":"l1","#
        + #""question":"\#(q)"},"card":{"seq":7,"post":{"id":"\#(q)","turn":"t1","call_id":"c1","#
        + #""questions":[{"question":"Who?","hint":"","options":[],"multiple":false}]},"#
        + #""status":"delivery_interrupted","#
        + #""answer":{"seq":11,"question":"\#(q)","operation_id":"\#(op)","input":"\#(attempt)"},"#
        + #""answers":[{"text":"readers"}],"attempt":"\#(attempt)","delivery_uncertain":false}}"#
    let d = try JSONDecoder().decode(AsyncQuestionDetail.self, from: Data(detail.utf8))
    #expect(d.target.owner.serverID == "srv")
    #expect(d.card.status == .deliveryInterrupted)
    #expect(d.card.attempt == attempt)
    #expect(d.card.answers == [Reply(text: "readers")])
    let receipt = #"{"seq":11,"question":"\#(q)","operation_id":"\#(op)","input":"\#(attempt)"}"#
    let r = try JSONDecoder().decode(AsyncReceipt.self, from: Data(receipt.utf8))
    #expect(r.seq == 11 && r.operationID == op && r.input == attempt)
}
