@testable import EvKit
import Foundation
import Testing

private func decoded(_ name: String, _ args: [String: String]) throws -> ToolCall {
    let json = try JSONSerialization.data(withJSONObject: ["id": "c1", "name": name, "arguments": args])
    return try JSONDecoder().decode(ToolCall.self, from: json)
}

private func call(_ args: [String: String], result: String?, running: Bool = false) throws -> ToolItem {
    var item = try ToolItem(call: decoded("subagent", args))
    if !running {
        item.result = result ?? ""
    }
    return item
}

struct SubagentTests {
    private let id = "c1a37f2f52e07d4f24cbf745b2b6fd43"

    @Test func aScheduledAgentNamesItsSessionFromTheOutput() throws {
        let tool = try call(["task": "Run a shell command to report your cwd"], result: "subagent \(id): scheduled")
        let agent = try #require(SubagentCall(tool))
        #expect(agent.session == id && agent.phase == .scheduled && agent.result == nil)
        #expect(agent.task == "Run a shell command to report your cwd")
    }

    @Test func aFinishedWaitReadsItsResult() throws {
        let tool = try call(["session": id], result: "subagent \(id): result: /home/ev/.local/state\nmore")
        let agent = try #require(SubagentCall(tool))
        #expect(agent.session == id && agent.phase == .finished)
        #expect(agent.result == "/home/ev/.local/state")
    }

    @Test func aRunningWaitWaits() throws {
        let agent = try #require(try SubagentCall(call(["session": id], result: nil, running: true)))
        #expect(agent.phase == .waiting && agent.result == nil)
    }

    @Test func otherToolsAreNotAgents() throws {
        let item = try ToolItem(call: decoded("shell", [:]))
        #expect(SubagentCall(item) == nil)
    }
}
