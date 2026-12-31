@testable import EvKit
import Foundation
import Testing

private func decoded(_ name: String, _ args: [String: String]) throws -> ToolCall {
    let json = try JSONSerialization.data(withJSONObject: ["id": UUID().uuidString, "name": name, "arguments": args])
    return try JSONDecoder().decode(ToolCall.self, from: json)
}

/// A subagent call; `child` is what the server recorded with its result.
private func call(_ args: [String: String], result: String?, child: String = "") throws -> ToolItem {
    var item = try ToolItem(call: decoded("subagent", args))
    item.result = result
    item.child = result == nil ? "" : child
    return item
}

struct SubagentTests {
    private let id = "c1a37f2f52e07d4f24cbf745b2b6fd43"

    @Test func aScheduledAgentIsItsRecordedChild() throws {
        let tool = try call(["task": "Report your cwd"], result: "subagent \(id): scheduled; status running", child: id)
        let agent = try #require(SubagentCall(tool))
        #expect(agent.session == id && agent.phase == .scheduled && agent.result == nil)
        #expect(agent.localChild(places: [:]) == id)
    }

    @Test func prosePointsAtNoChild() throws {
        // an older server records no fact: the id in the words is not taken.
        let tool = try call(["task": "Report your cwd"], result: "subagent \(id): scheduled")
        #expect(try #require(SubagentCall(tool)).session == nil)
    }

    /// A wait reads whole on its own: a local agent has no machine to
    /// follow the verb.
    @Test func aWaitSaysWhatItWaitsFor() throws {
        let local = try call(["session": id], result: nil)
        #expect(ToolPresentation.headline(local) == "Waiting for agent")
        let remote = try call(["session": id, "machine": "toronto-ev-6hjf"], result: "done", child: id)
        #expect(ToolPresentation.headline(remote) == "Waited for agent toronto-ev-6hjf")
    }

    @Test func aRemoteChildIsNotLinkedFromAWaitByID() throws {
        let launch = try call(["task": "Build on Linux", "machine": "toronto-ev-6hjf"], result: "scheduled", child: id)
        let wait = try call(["session": id], result: "subagent \(id): done; status finished", child: id)
        let places = SubagentCall.places(in: [launch, wait])
        #expect(try #require(SubagentCall(launch)).localChild(places: places) == nil)
        #expect(try #require(SubagentCall(wait)).localChild(places: places) == nil)
    }

    @Test func aLocalChildIsLinkedFromItsWait() throws {
        let launch = try call(["task": "Read the docs"], result: "scheduled", child: id)
        let wait = try call(["session": id], result: "subagent \(id): result: /home/ev/work\\nmore", child: id)
        let places = SubagentCall.places(in: [launch, wait])
        let agent = try #require(SubagentCall(wait))
        #expect(agent.phase == .finished && agent.localChild(places: places) == id)
        // a wait whose child was scheduled elsewhere, or earlier: unplaced.
        #expect(agent.localChild(places: [:]) == nil)
    }

    @Test func aRunningWaitWaitsOnItsNamedChild() throws {
        let agent = try #require(SubagentCall(call(["session": id], result: nil)))
        #expect(agent.phase == .waiting && agent.session == id && agent.result == nil)
    }

    @Test(arguments: ["stop", "models"])
    func stopsAndModelListsAreOrdinaryCalls(action: String) throws {
        #expect(try SubagentCall(call(["action": action, "session": id], result: "ok")) == nil)
    }

    @Test func aResultCarriesItsRecordedChild() throws {
        let facts = #""facts":{"subagent":{"child":"\#(id)","status":"running"}}"#
        let json = #"{"role":"tool","tool_call_id":"c1","text":"subagent x: scheduled",\#(facts)}"#
        #expect(try JSONDecoder().decode(Message.self, from: Data(json.utf8)).subagentChild == id)
        let plain = #"{"role":"tool","tool_call_id":"c1","text":"ok"}"#
        #expect(try JSONDecoder().decode(Message.self, from: Data(plain.utf8)).subagentChild.isEmpty)
    }

    @Test func otherToolsAreNotAgents() throws {
        #expect(try SubagentCall(ToolItem(call: decoded("shell", [:]))) == nil)
    }
}
