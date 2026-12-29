import EvKit
import Foundation

/// A single disclosure between messages. Build the labels while folding
/// the journal so scrolling never has to read tool arguments or results.
package struct ActivityRun: Sendable {
    package struct Line: Identifiable, Equatable, Sendable {
        package let id: String
        package let symbol: String
        package var title: String
        package var subject = ""
        package var note = ""
        package var failed = false
        package var parent: String?
        package var calls = 0
        /// Kept separate from the copyable, public activity label.
        package var file: String?
    }

    package let title: String
    package let lines: [Line]
    package let failures: Int
    let unfinished: Bool

    init(_ run: WorkRun, live: Bool) {
        var lines: [Line] = []
        var group: Int?
        var finished: [ToolItem] = []
        var calls = 0
        var thoughts = 0
        var failures = 0
        var unfinished = false
        for item in run.items {
            switch item.kind {
            case let .assistant(text):
                group = lines.count
                lines.append(Line(id: item.id, symbol: "text.bubble", title: text))
            case let .thinking(thought):
                // EvKit takes this from reasoning.text. The server projects
                // only Codex summary_text here, separately from native replay.
                thoughts += 1
                if let heading = group, lines[heading].calls > 0 {
                    group = nil
                }
                let timing = thought.seconds > 0 ? ThinkingLabel.firstOutput(thought.seconds) : ""
                lines.append(Line(
                    id: item.id, symbol: "brain", title: thought.summary ?? "Reasoning",
                    note: timing, parent: group.map { lines[$0].id },
                ))
            case let .tool(raw):
                let tool = raw.activityLabel
                calls += 1
                if tool.preamble == nil {
                    group = nil
                }
                var line = Self.call(tool, source: raw, id: item.id, live: live)
                if let group {
                    line.parent = lines[group].id
                    lines[group].calls += 1
                    if line.failed {
                        lines[group].failed = true
                    }
                }
                lines.append(line)
                failures += line.failed ? 1 : 0
                unfinished = unfinished || live && tool.isRunning
                if line.note.isEmpty, raw.call.name != "shell" || tool.status.exitCode != nil {
                    finished.append(tool)
                }
            default: break
            }
        }
        self.lines = lines
        self.failures = failures
        self.unfinished = unfinished
        title = Self.summary(finished, calls: calls, thoughts: thoughts)
    }

    private static func summary(_ finished: [ToolItem], calls: Int, thoughts: Int) -> String {
        var parts: [String] = []
        if !finished.isEmpty {
            parts.append(ToolSummary.describe(finished))
        }
        if calls > finished.count {
            let count = calls - finished.count
            let other = finished.isEmpty ? "" : "other "
            parts.append("\(count) \(other)" + (count == 1 ? "call" : "calls"))
        }
        if thoughts > 0 {
            parts.append(parts.isEmpty ? "Reasoning" : "reasoning")
        }
        return parts.joined(separator: ", ")
    }

    private static func call(_ tool: ToolItem, source: ToolItem, id: String, live: Bool) -> Line {
        var label = tool
        if tool.isRunning, !live {
            label.interrupted = true
        }
        let shown = ToolPresentation(label)
        var line = Line(id: id, symbol: shown.symbol, title: shown.verb)
        if tool.refused {
            line.note = tool.approved == false ? "Denied" : "Not approved"
        } else if tool.skipped {
            line.note = "Skipped"
        } else if tool.interrupted {
            line.note = "Interrupted"
            line.failed = true
        } else if let code = shown.status.exitCode, code != 0 {
            line.note = "Exit \(code)"
            line.failed = true
        } else if tool.failed {
            line.note = "Failed"
            line.failed = true
        } else if tool.isBackground {
            line.note = "Last seen running"
        } else if tool.isRunning {
            line.note = live ? "Running" : "No result"
        }
        line.subject = source.activitySubject
        line.file = line.note.isEmpty ? source.previewPath : nil
        if source.call.name == "Bash", line.note.isEmpty {
            line.title = "Ran"
        }
        if ["shell", "Bash"].contains(source.call.name), line.subject.isEmpty,
           ["Ran", "Running", "Started", "Attempted to run"].contains(line.title)
        {
            line.subject = "a command"
        }
        return line
    }
}

extension FeedItem {
    var belongsToRun: Bool {
        switch kind {
        case .tool, .thinking: true
        case .assistant: isPreamble
        default: false
        }
    }
}

private extension ToolItem {
    var previewPath: String? {
        guard result != nil, ["read_file", "write_file", "edit_file"].contains(call.name),
              let path = call.arguments["path"]?.string ?? call.arguments["file_path"]?.string,
              path.utf8.count <= 4096 else { return nil }
        return path
    }

    /// ToolPresentation normally includes arguments and unknown names.
    /// Project the action before choosing the verb. Never use its subject,
    /// which can also come from a historical approval's free-form effect.
    var activityLabel: ToolItem {
        var label = self
        label.call.arguments = .null
        switch call.name {
        case "Bash": label.call.name = "shell"
        case "Read": label.call.name = "read_file"
        case "Edit", "MultiEdit": label.call.name = "edit_file"
        case "Write": label.call.name = "write_file"
        case "Grep": label.call.name = "grep_files"
        case "Glob": label.call.name = "glob_files"
        case "shell":
            if let action = call.arguments["action"]?.string, ["list", "poll", "stop"].contains(action) {
                label.call.arguments = .object(["action": .string(action)])
            }
        case "subagent":
            if let task = call.arguments["task"]?.string, !task.isEmpty {
                label.call.arguments = .object(["task": .string("assigned")])
            }
        case "update_goal": break
        case "read_file", "write_file", "edit_file", "glob_files", "grep_files", "codemode", "plan",
             "get_goal", "present_plan", "browser", "skill", "session_self": break
        case let name where name.hasPrefix("session_"): label.call.name = "session_action"
        case let name where name.hasPrefix("mcp__"): label.call.name = "mcp__tool"
        default: label.call.name = "a tool"
        }
        return label
    }

    /// Use fixed descriptions even when the provider supplies a path,
    /// command line, URL or search term.
    var activitySubject: String {
        switch call.name {
        case "Read", "Write", "Edit", "MultiEdit", "read_file", "write_file", "edit_file":
            let path = call.arguments["path"]?.string ?? call.arguments["file_path"]?.string ?? ""
            if path.hasSuffix(".swift") {
                return "a Swift file"
            }
            if path.hasSuffix(".rs") {
                return "a Rust file"
            }
            if path.hasSuffix(".md") {
                return "a Markdown file"
            }
            return "a file"
        case "shell", "Bash":
            let command = call.arguments["command"]?.string ?? ""
            for name in ["git", "cargo", "swift", "rg", "make", "ls", "xcodebuild"] {
                if command == name || command.hasPrefix(name + " ") {
                    return name
                }
            }
            return ""
        case let name where name.hasPrefix("mcp__"): return "an MCP tool"
        default: return ""
        }
    }
}
