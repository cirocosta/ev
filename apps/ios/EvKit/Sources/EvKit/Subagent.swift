import Foundation

/// A `subagent` call as a row reads it: the child session it scheduled or
/// waited for, its task, where it runs, and what it came back with.
public struct SubagentCall: Equatable, Sendable {
    public enum Phase: Equatable, Sendable {
        /// Scheduled; the parent has not waited for it yet.
        case scheduled
        /// The parent waits for it now.
        case waiting
        /// It came back.
        case finished
        case failed
    }

    /// The child session, when the call or its output names one.
    public var session: String?
    public var task: String
    /// The machine it runs on; empty for the parent's own.
    public var machine: String
    public var phase: Phase
    /// The first line of what it came back with, for a wait that ended.
    public var result: String?

    /// Nil for a call that is not to a subagent, and for one that stops a
    /// child, lists models or was refused: those read as ordinary calls.
    public init?(_ tool: ToolItem) {
        guard tool.call.name == "subagent", !tool.refused else { return nil }
        let arg = { (key: String) in tool.call.arguments[key]?.string ?? "" }
        guard arg("action").isEmpty else { return nil }
        task = arg("task")
        machine = arg("machine")
        let output = tool.result ?? ""
        // the child as the server recorded it with the result; before the
        // result, a wait's own `session`. never a reference in its prose.
        let named = arg("session")
        session = !tool.child.isEmpty ? tool.child : (named.isEmpty ? nil : named)
        let waits = task.isEmpty
        if tool.failed || tool.interrupted {
            phase = .failed
        } else if waits {
            phase = tool.isRunning ? .waiting : .finished
        } else {
            phase = .scheduled
        }
        result = waits && !tool.isRunning ? Self.result(in: output) : nil
    }

    /// Where each child scheduled in `tools` runs: its machine, or empty
    /// for the parent's own. A wait names no machine, so only a child
    /// scheduled here can be placed.
    public static func places(in tools: [ToolItem]) -> [String: String] {
        var places: [String: String] = [:]
        for tool in tools {
            guard let agent = SubagentCall(tool), agent.phase != .failed, !agent.task.isEmpty,
                  let child = agent.session else { continue }
            places[child] = agent.machine
        }
        return places
    }

    /// The child, when it is known to be a session of the parent's own
    /// machine: a scheduled one that names no machine, or one waited for
    /// that `places` put here. Nil wherever that is not certain.
    public func localChild(places: [String: String]) -> String? {
        guard let session else { return nil }
        if !task.isEmpty {
            return machine.isEmpty ? session : nil
        }
        return places[session] == "" ? session : nil
    }

    /// What a wait's output says the child came back with: its first line
    /// past the "subagent <id>:" prefix and a leading "result" word.
    static func result(in output: String) -> String? {
        var line = ToolPresentation.firstLine(of: output).line
        if let colon = line.firstIndex(of: ":"), line.hasPrefix("subagent ") {
            line = line[line.index(after: colon)...]
        }
        var text = line.trimmingCharacters(in: .whitespaces)
        for word in ["result:", "result"] where text.lowercased().hasPrefix(word) {
            text = String(text.dropFirst(word.count)).trimmingCharacters(in: .whitespaces)
        }
        return text.isEmpty ? nil : text
    }
}
