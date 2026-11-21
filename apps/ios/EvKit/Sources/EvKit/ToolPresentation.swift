import Foundation

/// How a tool row reads: a verb for its state, what it acted on, and an
/// SF Symbol. The wording follows crates/ev-live/src/row/tools.rs.
public struct ToolPresentation: Sendable, Equatable {
    public var verb: String
    public var subject: String
    public var symbol: String

    public init(_ tool: ToolItem) {
        let call = tool.call
        let arg = { (k: String) in call.arguments[k]?.string ?? "" }
        var words: (attempt: String, active: String, done: String)
        switch call.name {
        case "shell":
            switch arg("action") {
            case "poll": words = ("check command", "Checking command", "Checked command")
            case "stop": words = ("stop command", "Stopping command", "Stopped command")
            case "list": words = ("list commands", "Listing commands", "Listed commands")
            default: words = ("run", "Running", "Ran")
            }
            subject = arg("command")
            symbol = "terminal"
        case "read_file":
            words = ("read", "Reading", "Read")
            subject = arg("path")
            symbol = "doc.text"
        case "write_file":
            words = ("write", "Writing", "Wrote")
            subject = arg("path")
            symbol = "square.and.pencil"
        case "edit_file":
            words = ("edit", "Editing", "Edited")
            subject = arg("path")
            symbol = "pencil.line"
        case "glob_files":
            words = ("list files", "Listing files", "Listed files")
            subject = arg("pattern")
            symbol = "folder"
        case "grep_files":
            words = ("search", "Searching", "Searched")
            subject = arg("query").isEmpty ? arg("pattern") : arg("query")
            symbol = "magnifyingglass"
        case "codemode":
            words = ("run program", "Running program", "Ran program")
            subject = ""
            symbol = "curlybraces"
        case "plan":
            words = ("update plan", "Updating plan", "Updated plan")
            subject = arg("title")
            symbol = "checklist"
        case "subagent":
            words = arg("task").isEmpty
                ? ("wait for", "Waiting for", "Waited for")
                : ("schedule agent", "Scheduling agent", "Scheduled agent")
            subject = arg("task").isEmpty ? arg("machine") : arg("task")
            symbol = "person.2"
        case "memory":
            words = ("use memory", "Using memory", "Used memory")
            if arg("action") == "add" {
                words = ("remember", "Remembering", "Remembered")
            }
            if arg("action") == "search" {
                words = ("search memory", "Searching memory", "Searched memory")
            }
            subject = arg("text").isEmpty ? arg("query") : arg("text")
            symbol = "brain"
        case "browser":
            words = ("browse", "Browsing", "Browsed")
            subject = arg("url")
            symbol = "globe"
        case "skill":
            words = ("load skill", "Loading skill", "Loaded skill")
            subject = arg("name")
            symbol = "book"
        case let name where name.hasPrefix("session_"):
            words = ("use sessions", "Using sessions", "Used sessions")
            subject = ""
            symbol = "rectangle.stack"
        case let name where name.hasPrefix("mcp__"):
            words = ("call", "Calling", "Called")
            subject = name.split(separator: "_").last.map(String.init) ?? name
            symbol = "puzzlepiece.extension"
        default:
            words = ("use \(call.name)", "Using \(call.name)", "Used \(call.name)")
            subject = ""
            symbol = "wrench.and.screwdriver"
        }
        if tool.awaitsDecision {
            verb = "Wants to \(words.attempt)"
        } else if tool.approved == false {
            verb = "Denied: \(words.attempt)"
        } else if tool.skipped {
            verb = "Skipped \(words.active.lowercased())"
        } else if tool.failed || tool.interrupted {
            verb = "Attempted to \(words.attempt)"
        } else if tool.result != nil {
            verb = words.done
            // a shell run proves it ran only with an exit code; a command
            // still running when the tool returned went to the background.
            if call.name == "shell", ["", "run"].contains(arg("action")) {
                if tool.isBackground {
                    verb = "Started"
                } else if tool.exitCode == nil {
                    verb = "Requested command"
                }
            }
        } else {
            verb = words.active
        }
        subject = subject.split(separator: "\n", omittingEmptySubsequences: true).first.map(String.init) ?? ""
    }
}

public extension ToolItem {
    /// The output a person reads: a shell result's `output` when the
    /// result is the shell tool's JSON observation, else the text.
    var output: String? {
        guard let result else { return nil }
        guard result.hasPrefix("{"),
              let value = try? JSONDecoder().decode(JSONValue.self, from: Data(result.utf8)),
              let id = value["id"]?.string, !id.isEmpty
        else { return result }
        return value["output"]?.string ?? ""
    }

    /// The exit code of a finished shell command, when the result says.
    var exitCode: Int? {
        guard let result, result.hasPrefix("{"),
              let value = try? JSONDecoder().decode(JSONValue.self, from: Data(result.utf8)),
              case let .number(n)? = value["exit_code"]
        else { return nil }
        return Int(n)
    }

    /// A shell command that still ran when the tool returned, so the
    /// turn went on without its exit code.
    var isBackground: Bool {
        guard let result, result.hasPrefix("{"),
              let value = try? JSONDecoder().decode(JSONValue.self, from: Data(result.utf8))
        else { return false }
        return value["running"] == .bool(true)
    }

    /// Waits for a person's decision.
    var awaitsDecision: Bool {
        approval != nil && approved == nil
    }
}

/// What the feed shows: messages as they are, and each run of
/// consecutive tool calls folded into one group. A call that waits for a
/// decision stands alone so it is never hidden.
public enum FeedBlock: Identifiable, Sendable {
    case item(FeedItem)
    case tools(id: String, [ToolItem])

    public var id: String {
        switch self {
        case let .item(i): i.id
        case let .tools(id, _): id
        }
    }
}

public extension Transcript {
    var blocks: [FeedBlock] {
        var out: [FeedBlock] = []
        var run: [ToolItem] = []
        var runID = ""
        func flush() {
            if !run.isEmpty {
                out.append(.tools(id: runID, run))
            }
            run = []
        }
        for item in items {
            if case let .tool(t) = item.kind, !t.awaitsDecision {
                if run.isEmpty {
                    runID = "tools-" + item.id
                }
                run.append(t)
            } else {
                flush()
                out.append(.item(item))
            }
        }
        flush()
        return out
    }
}

/// One line for a run of tool calls, such as "Ran 3 commands, read 2
/// files".
public enum ToolSummary {
    public static func describe(_ tools: [ToolItem]) -> String {
        var counts: [(String, String, Int)] = []
        func add(_ singular: String, _ plural: String) {
            if let i = counts.firstIndex(where: { $0.0 == singular }) {
                counts[i].2 += 1
            } else {
                counts.append((singular, plural, 1))
            }
        }
        for t in tools {
            switch t.call.name {
            case "shell": add("ran a command", "ran %d commands")
            case "read_file": add("read a file", "read %d files")
            case "write_file", "edit_file": add("edited a file", "edited %d files")
            case "grep_files", "glob_files": add("searched once", "searched %d times")
            case "plan": add("updated the plan", "updated the plan")
            case "subagent": add("used an agent", "used %d agents")
            default: add("used a tool", "used %d tools")
            }
        }
        let parts = counts.map { $0.2 == 1 ? $0.0 : String(format: $0.1, $0.2) }
        return parts.joined(separator: ", ").sentenceCased
    }
}

public extension String {
    /// The first letter in upper case, the rest as written.
    var sentenceCased: String {
        prefix(1).uppercased() + dropFirst()
    }
}
