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

    /// Nil for a call that is not to a subagent.
    public init?(_ tool: ToolItem) {
        guard tool.call.name == "subagent" else { return nil }
        let arg = { (key: String) in tool.call.arguments[key]?.string ?? "" }
        task = arg("task")
        machine = arg("machine")
        let output = tool.result ?? ""
        let named = arg("session")
        session = named.isEmpty ? Self.id(in: output) : named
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

    /// The 32 hex digits after "subagent " in a call's output.
    static func id(in output: String) -> String? {
        guard let range = output.range(of: #"subagent [0-9a-f]{32}"#, options: .regularExpression) else { return nil }
        return String(output[range].dropFirst("subagent ".count))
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
