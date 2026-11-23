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

@Test func serverInfoReadsTheMachine() throws {
    let info = try JSONDecoder().decode(ServerInfo.self, from: Data(#"""
    {"api":9,"build":"b","name":"","host":{"os":"macos","arch":"aarch64","cpus":12,"load1":6.0,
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
    #expect(try EvClient.preparation(progress, id: "abc") == .progress("Copying the checkout from a"))
    #expect(try EvClient.preparation(#"{"type":"ping"}"#, id: "abc") == nil)
    let ready = #"{"type":"result","result":{"id":"abc","status":"idle","#
        + #""volume":{"handle":"h","inputs":[{"name":"ev"}]},"provisioning":{"ready":true}}}"#
    guard case let .created(session)? = try EvClient.preparation(ready, id: "abc") else {
        Issue.record("no session in the result frame")
        return
    }
    #expect(session.id == "abc")
    // a failure after the stream opened is its last frame, with the status
    // a plain response would have carried.
    #expect(throws: EvError.self) {
        try EvClient.preparation(#"{"type":"error","message":"no","code":"invalid","status":400}"#, id: "abc")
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
        try EvClient.preparation(frame, id: "abc")
    }
}

@Test func repositoryNamesItsCheckout() {
    #expect(EvClient.Repository(url: "https://github.com/cirocosta/ev.git", branch: "main").name == "ev")
    #expect(EvClient.Repository(url: "git@github.com:cirocosta/ev", branch: "main").name == "ev")
}

@Test func aVolumeSessionIsPlacedByItsInputs() throws {
    let json = #"""
    {"id":"a","cwd":"/state/volumes/live/40a7/data",
     "volume":{"handle":"40a7","inputs":[{"name":"ev","branch":"main"}]}}
    """#
    let session = try JSONDecoder().decode(SessionInfo.self, from: Data(json.utf8))
    #expect(session.place == "ev")
}

private func session(_ fields: String) throws -> SessionInfo {
    try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"1","status":"idle",\#(fields)}"#.utf8))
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
    let codex = try #require(catalog.providers.first)
    #expect(codex.accepts("high", for: "sol"))
    #expect(!codex.accepts("high", for: "luna"))
    #expect(codex.accepts("low", for: "luna"))
    // nothing to keep, or nothing declared: any model takes it.
    #expect(codex.accepts("", for: "luna"))
    #expect(try #require(catalog.providers.last).accepts("max", for: "any"))
}

/// "Finished today" is a turn that ended well today, not a session that
/// something touched today (#1276).
@Test func finishedTodayIsATurnThatEndedWellToday() throws {
    func session(_ fields: String) throws -> SessionInfo {
        try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"s","status":"idle",\#(fields)}"#.utf8))
    }
    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = try #require(TimeZone(identifier: "UTC"))
    let now = try #require(EvTime.parse("2026-11-22T15:00:00Z"))
    let touched = #""updated":"2026-11-22T14:00:00Z""#
    // never ran; finished yesterday and had a setting changed today;
    // finished today; failed today.
    #expect(try !session(touched).finished(on: now, in: calendar))
    #expect(try !session(touched + #","ended":{"status":"done","time":"2026-11-21T23:00:00Z"}"#)
        .finished(on: now, in: calendar))
    #expect(try session(touched + #","ended":{"status":"done","time":"2026-11-22T09:00:00Z"}"#)
        .finished(on: now, in: calendar))
    #expect(try !session(touched + #","ended":{"status":"error","time":"2026-11-22T09:00:00Z"}"#)
        .finished(on: now, in: calendar))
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

/// The widget's links, and what is no such link.
@Test func aLinkIntoTheAppSaysWhere() throws {
    func launch(_ s: String) throws -> Launch? {
        try Launch(link: #require(URL(string: s)))
    }
    #expect(try launch("ev://new") == .new(speaking: false))
    #expect(try launch("ev://new?speak=1") == .new(speaking: true))
    #expect(try launch("ev://new?speak=0") == .new(speaking: false))
    #expect(try launch("ev://sessions") == .sessions)
    #expect(try launch("ev://connect?url=http://a:1") == nil)
    #expect(try launch("https://new") == nil)
    #expect(try launch("ev://elsewhere") == nil)
}

@Test func goalCommandsMatchTheWire() throws {
    #expect(try json(.setGoal(id: "g", objective: "Run tests")) == [
        "type": .string("goal.set"), "id": .string("g"), "objective": .string("Run tests"),
    ])
    #expect(try json(.editGoal(tokenBudget: 0)) == ["type": .string("goal.edit"), "token_budget": .number(0)])
    #expect(try json(.pauseGoal) == ["type": .string("goal.pause")])
    #expect(try json(.resumeGoal) == ["type": .string("goal.resume")])
    #expect(try json(.clearGoal) == ["type": .string("goal.clear")])
}

@Test(arguments: [("complete", "complete", "model"), ("block", "blocked", "model"), ("limit", "budget_limited", "server")])
func goalRecordsAndListingDecode(action: String, status: String, origin: String) throws {
    let record = """
    {"type":"goal","seq":2,"goal":{"id":"g","action":"\(action)","origin":"\(origin)","reason":"Evidence"}}
    """
    let event = try JSONDecoder().decode(Event.self, from: Data(record.utf8))
    guard case let .goal(change) = event.payload else {
        Issue.record("expected a typed goal record")
        return
    }
    #expect(change.action == action)
    #expect(change.origin == origin)
    let listing = """
    {"id":"s","goal":{"id":"g","objective":"Run tests","status":"\(status)","used":1,"budget":8,"reason":"Evidence","since":2,"audits":[],"tokens_used":10}}
    """
    let session = try JSONDecoder().decode(SessionInfo.self, from: Data(listing.utf8))
    #expect(session.goal?.status == status)
    #expect(session.goal?.tokensUsed == 10)
}
