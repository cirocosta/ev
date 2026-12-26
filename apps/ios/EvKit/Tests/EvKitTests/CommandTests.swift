@testable import EvKit
import Foundation
import Testing

func json(_ c: Command) throws -> [String: JSONValue] {
    let data = try JSONEncoder().encode(c)
    guard case let .object(o) = try JSONDecoder().decode(JSONValue.self, from: data) else {
        Issue.record("not an object")
        return [:]
    }
    return o
}

/// the server refuses unknown fields, so each body must hold exactly the
/// fields of its command in crates/ev-protocol/src/command.rs.
@Test func commandBodiesMatchTheWire() throws {
    #expect(try json(.claimControl) == ["type": .string("control.claim")])
    #expect(try json(.submit(id: "a", text: "hi", mode: .queue)) == [
        "type": .string("input.submit"), "id": .string("a"), "text": .string("hi"), "mode": .string("queue"),
    ])
    #expect(try json(.submit(id: "a", text: "hi", mode: .steer, turn: "t1"))["turn"] == .string("t1"))
    // only steering names a turn; the server refuses it with queue.
    #expect(try json(.submit(id: "a", text: "hi", mode: .queue, turn: "t1"))["turn"] == nil)
    #expect(try json(.interrupt(turn: "t1")) == [
        "type": .string("turn.interrupt"),
        "expect": .object(["turn": .string("t1")]),
    ])
    #expect(try json(.interrupt(turn: "t1", takeControl: true, expectedIncarnation: "life")) == [
        "type": .string("turn.interrupt"), "expect": .object(["turn": .string("t1")]),
        "take_control": .bool(true), "expected_incarnation": .string("life"),
    ])
    let guardedStop = Command.interrupt(turn: "t1", expectedIncarnation: "life")
    let takingControl = try #require(guardedStop.takingControl)
    #expect(try json(takingControl) == json(.interrupt(turn: "t1", takeControl: true, expectedIncarnation: "life")))
    #expect(try json(.interrupt(turn: nil)) == ["type": .string("turn.interrupt")])
    #expect(try json(.decide(approval: "ap", approved: false)) == [
        "type": .string("approval.decide"), "approval": .string("ap"), "approved": .bool(false),
    ])
    #expect(try json(.answer(
        question: "q1",
        answers: [Reply(options: [0]), Reply(options: [0, 2], text: "keep it small")]
    )) == [
        "type": .string("question.answer"), "question": .string("q1"),
        "answers": .array([
            .object(["options": .array([.number(0)])]),
            .object(["options": .array([.number(0), .number(2)]), "text": .string("keep it small")]),
        ]),
    ])
    #expect(try json(.answer(question: "q1", answers: [], reason: "not now")) == [
        "type": .string("question.answer"), "question": .string("q1"), "reason": .string("not now"),
    ])
}

@Test func idsAre32LowercaseHex() {
    let id = EvID.make()
    #expect(id.count == 32)
    #expect(id.allSatisfy { "0123456789abcdef".contains($0) })
}

@Test func sessionEntryDecodes() throws {
    let s = try JSONDecoder().decode(SessionInfo.self, from: Data(#"""
    {"id":"22222222222222222222222222222222","cwd":"/tmp/work","title":"first input","status":"approval",
     "updated":"2026-10-18T18:00:00Z","meta":{"title":{"text":"Mine","client":"c"}},
     "approval":{"id":"ap","call_id":"c1","tool":"shell","effect":"run ls"},"future_field":{"x":1}}
    """#.utf8))
    #expect(s.displayTitle == "Mine")
    #expect(s.place == "work")
    #expect(s.needsAttention)
    #expect(s.approval?.effect == "run ls")
    #expect(!s.archived)
}

@Test func sessionEntryNeedsReviewOfAPresentedPlan() throws {
    let entry = { (status: String, extra: String) in
        try JSONDecoder().decode(SessionInfo.self, from: Data("""
        {"id":"s","cwd":"/w","status":"\(status)","updated":"2026-10-18T18:00:00Z"\(extra)}
        """.utf8))
    }
    let ready = try entry("idle", #","proposal":{"version":"v1"}"#)
    #expect(ready.proposal == "v1")
    #expect(ready.planReady)
    #expect(ready.needsAttention)
    let plain = try entry("idle", "")
    #expect(!plain.planReady)
    #expect(!plain.needsAttention)
    // a malformed field is no plan, and does not lose the entry.
    #expect(try !entry("idle", #","proposal":"v1""#).planReady)
    #expect(try !entry("running", #","proposal":{"version":"v1"}"#).planReady)
}

/// The session rests or works on beside such a question; a closed one takes no reply.
@Test(arguments: [("idle", true), ("running", true), ("closed", false)])
func sessionEntryNeedsAReplyToAWaitingQuestion(status: String, needs: Bool) throws {
    let entry = try JSONDecoder().decode(SessionInfo.self, from: Data(#"""
    {"id":"s","status":"\#(status)","waiting_question":{"count":2,"text":"Which one?"}}
    """#.utf8))
    #expect(entry.needsAttention == needs)
    #expect(entry.waitingQuestion == .init(count: 2, text: "Which one?"))
}

@Test func serverInfoReadsTheMachine() throws {
    let info = try JSONDecoder().decode(ServerInfo.self, from: Data(#"""
    {"api":10,"build":"b","name":"","host":{"os":"macos","arch":"aarch64","cpus":12,"load1":6.0,
     "mem_available":25,"mem_total":100,"disk":{"available":30,"total":120},"future":1}}
    """#.utf8))
    let host = try #require(info.host)
    #expect(host.cpuPressure == 0.5)
    #expect(host.memoryUsed == 0.75)
    #expect(host.diskUsed == 0.75)
}

@Test func catalogReadsModelsAndEfforts() throws {
    let catalog = try JSONDecoder().decode(Catalog.self, from: Data(#"""
    {"models":["gpt-6.2-sol","gpt-6-luna"],"efforts":["low","medium"],"providers":[]}
    """#.utf8))
    #expect(catalog.models == ["gpt-6.2-sol", "gpt-6-luna"])
    #expect(catalog.efforts == ["low", "medium"])
}

@Test func preparationFramesReportStepsThenTheSession() throws {
    let progress = #"{"type":"progress","message":"Copying the checkout from a"}"#
    #expect(try EvClient.preparation(Data(progress.utf8), id: "abc") == .progress("Copying the checkout from a"))
    #expect(try EvClient.preparation(Data(#"{"type":"ping"}"#.utf8), id: "abc") == nil)
    let ready = #"{"type":"result","result":{"id":"abc","status":"idle","#
        + #""volume":{"handle":"h","inputs":[{"name":"ev"}]},"provisioning":{"ready":true}}}"#
    guard case let .created(session)? = try EvClient.preparation(Data(ready.utf8), id: "abc") else {
        Issue.record("no session in the result frame")
        return
    }
    #expect(session.id == "abc")
    // a failure after the stream opened is its last frame, with the status
    // a plain response would have carried.
    #expect(throws: EvError.self) {
        try EvClient.preparation(
            Data(#"{"type":"error","message":"no","code":"invalid","status":400}"#.utf8),
            id: "abc"
        )
    }
}

@Test(arguments: [
    // another session's id.
    #"{"type":"result","result":{"id":"xyz","volume":{"handle":"h","inputs":[]},"provisioning":{"ready":true}}}"#,
    // no volume.
    #"{"type":"result","result":{"id":"abc","provisioning":{"ready":true}}}"#,
    // a volume still being filled.
    #"{"type":"result","result":{"id":"abc","volume":{"handle":"h","inputs":[]},"provisioning":{"ready":false}}}"#,
    #"{"type":"result","result":{"id":"abc","volume":{"handle":"h","inputs":[]}}}"#,
])
func aResultThatIsNotTheSessionAskedForIsRefused(frame: String) {
    // the caller would open it and send the first message there.
    #expect(throws: EvError.self) {
        try EvClient.preparation(Data(frame.utf8), id: "abc")
    }
}

@Test func repositoryNamesItsCheckout() {
    #expect(EvClient.Repository(url: "https://github.com/cirocosta/ev.git", branch: "main").name == "ev")
    #expect(EvClient.Repository(url: "git@github.com:cirocosta/ev", branch: "main").name == "ev")
}

@Test func regularGitHubCheckoutAcceptsTheIssueRepositoryURL() {
    let repository = GitHub.Repository(owner: "o", name: "r")
    let issue = EvClient.GitHubIssueInput(
        number: 7, address: "https://github.com/o/r/issues/7", repository: repository
    )
    #expect(issue?.repositoryURL.absoluteString == "https://github.com/o/r")
    let typed = EvClient.Repository(url: "https://github.com/o/r/", branch: "main")
    #expect(typed.input["repository"] == "https://github.com/o/r/")
}

@Test func aVolumeSessionIsPlacedByItsInputs() throws {
    let json = #"""
    {"id":"a","cwd":"/state/volumes/live/40a7/data",
     "volume":{"handle":"40a7","inputs":[{"name":"ev","branch":"main"}]}}
    """#
    let session = try JSONDecoder().decode(SessionInfo.self, from: Data(json.utf8))
    #expect(session.place == "ev")
}

/// An idle session `s` with these JSON fields besides.
func session(_ fields: String) throws -> SessionInfo {
    try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"s","status":"idle",\#(fields)}"#.utf8))
}

@Test func aSessionAtRestSaysWhyItDidNotFinish() throws {
    // a failed last turn: the first line of its error.
    let failed = try session(#""ended":{"status":"error","error":"provider (cyber_policy): flagged\nmore"}"#)
    #expect(failed.setback == .failed("provider (cyber_policy): flagged"))
    // it says it cannot go on: what it needs next, else where it stands.
    let blocked = try session(#""label":{"title":"t","state":"blocked","briefing":"stuck","next":"needs a token"}"#)
    #expect(blocked.setback == .blocked("needs a token"))
    let stuck = try session(#""label":{"title":"t","state":"blocked","briefing":"stuck"}"#)
    #expect(stuck.setback == .blocked("stuck"))
    // done, and stopped by the person, are not setbacks.
    #expect(try session(#""ended":{"status":"done"},"label":{"title":"t","state":"done"}"#).setback == nil)
    #expect(try session(#""ended":{"status":"interrupted"}"#).setback == nil)
    // while it works again, an earlier failure is past.
    let again = try JSONDecoder().decode(SessionInfo.self, from: Data(
        #"{"id":"1","status":"running","ended":{"status":"error","error":"x"}}"#.utf8
    ))
    #expect(again.setback == nil)
}

@Test func onlyTheServersOwnRefusalIsARefusal() {
    #expect(EvError(status: 400, code: "invalid", message: "bad").isRefusal)
    #expect(EvError(status: 409, code: "not_controller", message: "").isRefusal)
    // a gateway in front of the server, or the server failing, proves nothing.
    #expect(!EvError(status: 504, code: "", message: "Gateway Timeout").isRefusal)
    #expect(!EvError(status: 408, code: "upstream_timeout", message: "read timed out").isRefusal)
    #expect(!EvError(status: 409, code: "upstream_error", message: "").isRefusal)
    #expect(!EvError(status: 408, code: "conflict", message: "").isRefusal)
    #expect(!EvError(status: 404, code: "", message: "Not Found").isRefusal)
    #expect(!EvError(status: 500, code: "internal", message: "").isRefusal)
}

@Test func aPairingLinkCarriesAddressAndToken() throws {
    let link = try #require(URL(string: "ev://connect?url=http%3A%2F%2F192.168.1.5%3A7448&token=abc%2B1"))
    let pairing = try #require(Pairing(link: link))
    #expect(pairing.url.absoluteString == "http://192.168.1.5:7448")
    #expect(pairing.token == "abc+1")
    // and back, as a server prints it.
    #expect(try Pairing(link: #require(pairing.link)) == pairing)
    // a tailnet address needs no token.
    #expect(try Pairing(link: #require(URL(string: "ev://connect?url=http://mac.tailnet:7448")))?.token == "")
    // anything else is not a pairing.
    for bad in [
        "https://example.com",
        "ev://other?url=http://a",
        "ev://connect",
        "ev://connect?url=ftp://a",
        "ev://connect?url=nonsense",
    ] {
        #expect(try Pairing(link: #require(URL(string: bad))) == nil)
    }
}

@Test func theCatalogListsEveryProvidersModels() throws {
    let catalog = try JSONDecoder().decode(Catalog.self, from: Data(#"""
    {"models":["a"],"efforts":["low"],"future":1,"providers":[
      {"name":"codex","models":["gpt-x","gpt-y"],"efforts":["low","high"],"model_efforts":{"gpt-y":["max"]}},
      {"name":"router","models":["m"],"efforts":[],"model_efforts":{}}]}
    """#.utf8))
    #expect(catalog.providers.map(\.name) == ["codex", "router"])
    #expect(catalog.providers[0].efforts(for: "gpt-x") == ["low", "high"])
    #expect(catalog.providers[0].efforts(for: "gpt-y") == ["max"])
    // an older server lists no providers.
    let old = try JSONDecoder().decode(Catalog.self, from: Data(#"{"models":["a"],"efforts":["low"]}"#.utf8))
    #expect(old.providers.isEmpty)
}

/// A model keeps the session's effort only when it runs at it (#1289).
@Test func aModelSaysWhetherItKeepsAnEffort() throws {
    let catalog = try JSONDecoder().decode(Catalog.self, from: Data(#"""
    {"models":[],"efforts":[],"providers":[
      {"name":"codex","models":["sol","luna"],"efforts":["low","medium","high"],"model_efforts":{"luna":["low"]}},
      {"name":"plain","models":["any"],"efforts":[]}
    ]}
    """#.utf8))
    let (sol, luna) = (ModelChoice(provider: "codex", model: "sol"), ModelChoice(provider: "codex", model: "luna"))
    #expect(catalog.accepts("high", for: sol))
    #expect(!catalog.accepts("high", for: luna))
    #expect(catalog.accepts("low", for: luna))
    // nothing to keep, or nothing declared: any model takes it.
    #expect(catalog.accepts("", for: luna))
    #expect(catalog.accepts("max", for: ModelChoice(provider: "plain", model: "any")))
}

/// A session moves to a model with its own effort only when the model
/// runs at it. A session stored with no effort has none to keep: the
/// server journals the move as sent, so a model that names its efforts
/// gets one chosen with it, in the same change (#1289).
@Test func aSessionKeepsItsEffortOnlyWhereTheModelRunsAtIt() throws {
    let catalog = try JSONDecoder().decode(Catalog.self, from: Data(#"""
    {"models":[],"efforts":[],"providers":[
      {"name":"claude","models":["claude-sonnet-5-5"],"efforts":["low","medium","high"]},
      {"name":"plain","models":["any"],"efforts":[]}
    ]}
    """#.utf8))
    let claude = try #require(catalog.providers.first)
    #expect(claude.keeps("medium", movingTo: "claude-sonnet-5-5"))
    #expect(!claude.keeps("minimal", movingTo: "claude-sonnet-5-5"))
    #expect(!claude.keeps("", movingTo: "claude-sonnet-5-5"))
    // a model that names no efforts asks for none.
    #expect(try #require(catalog.providers.last).keeps("", movingTo: "any"))
    // kept: one change that names no effort. chosen: one that names all three.
    #expect(try json(.changeSettings(provider: "claude", model: "claude-sonnet-5-5", effort: nil)) == [
        "type": .string("settings.change"), "provider": .string("claude"), "model": .string("claude-sonnet-5-5"),
    ])
    #expect(try json(.changeSettings(provider: "claude", model: "claude-sonnet-5-5", effort: "high")) == [
        "type": .string("settings.change"), "provider": .string("claude"), "model": .string("claude-sonnet-5-5"),
        "effort": .string("high"),
    ])
}

/// "Finished today" is a turn that ended well today, not a session that
/// something touched today (#1276).
@Test func finishedTodayIsATurnThatEndedWellToday() throws {
    let today = try #require(EvTime.parse("2026-11-22T00:00:00Z")) ..< #require(EvTime.parse("2026-11-23T00:00:00Z"))
    let touched = #""updated":"2026-11-22T14:00:00Z""#
    // never ran; finished yesterday and had a setting changed today;
    // finished today; failed today; finished as tomorrow began.
    #expect(try !session(touched).finished(within: today))
    #expect(try !session(touched + #","ended":{"status":"done","time":"2026-11-21T23:00:00Z"}"#)
        .finished(within: today))
    #expect(try session(touched + #","ended":{"status":"done","time":"2026-11-22T09:00:00Z"}"#)
        .finished(within: today))
    #expect(try !session(touched + #","ended":{"status":"error","time":"2026-11-22T09:00:00Z"}"#)
        .finished(within: today))
    #expect(try !session(touched + #","ended":{"status":"done","time":"2026-11-23T00:00:00Z"}"#)
        .finished(within: today))
}

/// A machine's name alone is the ten ports an ev server takes on a
/// tailnet; an address that names a port, a path or https is itself.
@Test func aBareNameIsEveryTailnetPort() {
    let found = Address.candidates(" xps ")
    #expect(found.count == 10)
    #expect(found.first?.absoluteString == "http://xps:7448")
    #expect(found.last?.absoluteString == "http://xps:7457")
    #expect(Address.candidates("xps.tail1234.ts.net").count == 10)
    #expect(Address.candidates("http://100.64.0.7").first?.absoluteString == "http://100.64.0.7:7448")
    #expect(Address.candidates("xps:7450").map(\.absoluteString) == ["http://xps:7450"])
    #expect(Address.candidates("http://10.0.0.5:7448").map(\.absoluteString) == ["http://10.0.0.5:7448"])
    #expect(Address.candidates("https://ev.example.com").map(\.absoluteString) == ["https://ev.example.com"])
    #expect(Address.candidates("http://host/ev").map(\.absoluteString) == ["http://host/ev"])
    #expect(Address.candidates("[fd7a::1]").first?.absoluteString == "http://[fd7a::1]:7448")
    #expect(Address.candidates("").isEmpty)
    #expect(Address.candidates("not a url").isEmpty)
}

/// A server's line is an offer only when it names the machine that sent
/// it; a line that points the phone anywhere else is dropped.
@Test func anAnnouncementMustNameItsSender() throws {
    func line(_ address: String, name: String = "xps", ev: Int = 1) -> Data {
        Data(#"{"ev":\#(ev),"name":"\#(name)","address":"\#(address)","version":"7"}"#.utf8)
    }
    let offer = try #require(Announcement.offer(line: line("http://100.64.0.7:7448"), from: "100.64.0.7"))
    #expect(offer.name == "xps")
    #expect(offer.url.absoluteString == "http://100.64.0.7:7448")
    // an IPv6 address is written with brackets in a URL and a zone on a socket.
    #expect(Announcement.offer(line: line("http://[fd7a:115c::7]:7449"), from: "FD7A:115C::7%utun4") != nil)
    // a listener of both families reports an IPv4 caller wrapped as IPv6.
    #expect(Announcement.offer(line: line("http://100.64.0.7:7448"), from: "::ffff:100.64.0.7") != nil)
    #expect(Announcement.offer(line: line("http://100.64.0.9:7448"), from: "::ffff:100.64.0.7") == nil)
    // another machine's address, no port, another scheme, another version.
    #expect(Announcement.offer(line: line("http://100.64.0.9:7448"), from: "100.64.0.7") == nil)
    #expect(Announcement.offer(line: line("http://100.64.0.7"), from: "100.64.0.7") == nil)
    #expect(Announcement.offer(line: line("https://100.64.0.7:7448"), from: "100.64.0.7") == nil)
    #expect(Announcement.offer(line: line("http://100.64.0.7:7448", ev: 2), from: "100.64.0.7") == nil)
    // a name is one short line; anything else is not shown to a person.
    #expect(Announcement.offer(line: line("http://100.64.0.7:7448", name: ""), from: "100.64.0.7") == nil)
    #expect(Announcement.offer(
        line: line("http://100.64.0.7:7448", name: String(repeating: "x", count: 65)),
        from: "100.64.0.7"
    ) == nil)
    #expect(Announcement.offer(line: Data("hello".utf8), from: "100.64.0.7") == nil)
    #expect(Announcement.offer(line: Data(repeating: 0x20, count: 2000), from: "100.64.0.7") == nil)
}

/// A launch that waits for setup keeps where it leads and drops the
/// request to listen.
@Test func aLaunchHeldForSetupDoesNotListen() {
    #expect(Launch.new(.dictation).withoutCapture == .new(.typing))
    // a live room opens a microphone too: it waits for its own tap.
    #expect(Launch.new(.live).withoutCapture == .new(.typing))
    #expect(Launch.new(.typing).withoutCapture == .new(.typing))
    #expect(Launch.sessions.withoutCapture == .sessions)
}

/// The widget's links, and what is no such link.
@Test func aLinkIntoTheAppSaysWhere() throws {
    func launch(_ s: String) throws -> Launch? {
        try Launch(link: #require(URL(string: s)))
    }
    #expect(try launch("ev://new") == .new(.typing))
    #expect(try launch("ev://new?speak=1") == .new(.dictation))
    #expect(try launch("ev://new?speak=0") == .new(.typing))
    #expect(try launch("ev://new?live=1") == .new(.live))
    #expect(try launch("ev://new?live=0") == .new(.typing))
    #expect(try launch("ev://new?live") == .new(.typing))
    // both asked for: the conversation, not a field to fill.
    #expect(try launch("ev://new?speak=1&live=1") == .new(.live))
    #expect(try launch("ev://sessions") == .sessions)
    #expect(try launch("ev://connect?url=http://a:1") == nil)
    #expect(try launch("https://new") == nil)
    #expect(try launch("ev://elsewhere") == nil)
}

@Test(arguments: [false, true])
func commandConflictKeepsTheOptionalReason(typed: Bool) throws {
    let url = try #require(URL(string: "http://localhost/commands"))
    let response = try #require(HTTPURLResponse(url: url, statusCode: 409, httpVersion: nil, headerFields: nil))
    let json = typed
        ? #"{"code":"conflict","reason":"steer_turn_mismatch","error":"changed"}"#
        : #"{"code":"conflict","error":"changed"}"#
    do {
        try EvClient.check(response, Data(json.utf8))
        Issue.record("the 409 response was accepted")
    } catch let error as EvError {
        #expect(error.code == "conflict")
        #expect(error.reason == (typed ? "steer_turn_mismatch" : nil))
    }
}

@Test(arguments: [
    (Command.GoalAction.pause, "goal.pause"), (.resume, "goal.resume"), (.clear, "goal.clear"),
])
func goalActionsGuardBothCommandAndClaim(action: Command.GoalAction, type: String) throws {
    let command = Command.goalActionGuarded(action, expectedIncarnation: "life")
    #expect(try json(command) == ["type": .string(type), "expected_incarnation": .string("life")])
    #expect(command.claimIncarnation == "life")
}

@Test func setupCommandsKeepOptionalIncarnation() throws {
    let goal = Command.setGoal(id: "g", objective: "ship it", expectedIncarnation: "life")
    #expect(try json(goal) == [
        "type": .string("goal.set"), "id": .string("g"), "objective": .string("ship it"),
        "expected_incarnation": .string("life"),
    ])
    #expect(goal.claimIncarnation == "life")
    #expect(try json(.setPlanning(true, expectedIncarnation: "life")) == [
        "type": .string("planning.set"), "enabled": .bool(true), "expected_incarnation": .string("life"),
    ])
    #expect(try json(.setPlanning(true)) == ["type": .string("planning.set"), "enabled": .bool(true)])
    #expect(try json(.changeSettings(model: "m", expectedIncarnation: "life")) == [
        "type": .string("settings.change"), "model": .string("m"), "expected_incarnation": .string("life"),
    ])
}

@Test func goalExpectationsEncodeOnlyTheObservedIdentity() throws {
    let absent = GoalExpectation(nil)
    #expect(try json(.setGoal(id: "next", objective: "new", expect: absent)) == [
        "type": .string("goal.set"), "id": .string("next"), "objective": .string("new"),
        "expect": .object(["kind": .string("absent")]),
    ])
    var goal = Goal(plan: "original", id: "first")
    let matching: [String: JSONValue] = [
        "kind": .string("matching"), "id": .string("first"), "objective": .string("original"),
    ]
    for status in [Goal.Status.working, .paused, .blocked, .spent] {
        goal.status = status
        for action in [Command.GoalAction.pause, .resume, .clear] {
            let command = Command.goalActionGuarded(action, expectedIncarnation: "life", expect: GoalExpectation(goal))
            #expect(try json(command) == [
                "type": .string("goal.\(action.rawValue)"), "expected_incarnation": .string("life"),
                "expect": .object(matching),
            ])
            #expect(command.claimIncarnation == "life")
        }
    }
    goal.status = .done
    var finished = matching
    finished["finished"] = .bool(true)
    #expect(try json(.setGoal(id: "next", objective: "new", expectedIncarnation: "life", expect: GoalExpectation(goal)))
        == [
            "type": .string("goal.set"), "id": .string("next"), "objective": .string("new"),
            "expected_incarnation": .string("life"), "expect": .object(finished),
        ])
    #expect(try json(.pauseGoal) == ["type": .string("goal.pause")])
    #expect(try json(.resumeGoal) == ["type": .string("goal.resume")])
    #expect(try json(.clearGoal) == ["type": .string("goal.clear")])
}
