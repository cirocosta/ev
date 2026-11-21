import Foundation

/// How a tool row reads: a verb for its state, what it acted on, and an
/// SF Symbol. The wording follows crates/ev-live/src/row/tools.rs.
public struct ToolPresentation: Sendable, Equatable {
    public var verb: String
    public var subject: String
    public var symbol: String

    public init(_ tool: ToolItem) {
        let kind = Kind(tool.call)
        symbol = kind.symbol
        subject = kind.subject.split(separator: "\n", omittingEmptySubsequences: true).first.map(String.init) ?? ""
        verb = Self.verb(tool, kind.words)
    }

    /// The infinitive, active, and completed wording of a call.
    struct Words {
        var attempt: String
        var active: String
        var done: String

        init(_ attempt: String, _ active: String, _ done: String) {
            self.attempt = attempt
            self.active = active
            self.done = done
        }
    }

    /// What a call is, from its tool name and arguments.
    struct Kind {
        var words: Words
        var subject = ""
        var symbol = "wrench.and.screwdriver"

        // one case per tool reads as a table; splitting it would scatter it.
        // swiftlint:disable:next function_body_length
        init(_ call: ToolCall) {
            let arg = { (key: String) in call.arguments[key]?.string ?? "" }
            switch call.name {
            case "shell":
                words = switch arg("action") {
                case "poll": Words("check command", "Checking command", "Checked command")
                case "stop": Words("stop command", "Stopping command", "Stopped command")
                case "list": Words("list commands", "Listing commands", "Listed commands")
                default: Words("run", "Running", "Ran")
                }
                subject = arg("command")
                symbol = "terminal"
            case "read_file":
                words = Words("read", "Reading", "Read")
                (subject, symbol) = (arg("path"), "doc.text")
            case "write_file":
                words = Words("write", "Writing", "Wrote")
                (subject, symbol) = (arg("path"), "square.and.pencil")
            case "edit_file":
                words = Words("edit", "Editing", "Edited")
                (subject, symbol) = (arg("path"), "pencil.line")
            case "glob_files":
                words = Words("list files", "Listing files", "Listed files")
                (subject, symbol) = (arg("pattern"), "folder")
            case "grep_files":
                words = Words("search", "Searching", "Searched")
                (subject, symbol) = (arg("query").isEmpty ? arg("pattern") : arg("query"), "magnifyingglass")
            case "codemode":
                words = Words("run program", "Running program", "Ran program")
                symbol = "curlybraces"
            case "plan":
                words = Words("update plan", "Updating plan", "Updated plan")
                (subject, symbol) = (arg("title"), "checklist")
            case "subagent":
                let waits = arg("task").isEmpty
                words = waits
                    ? Words("wait for", "Waiting for", "Waited for")
                    : Words("schedule agent", "Scheduling agent", "Scheduled agent")
                (subject, symbol) = (waits ? arg("machine") : arg("task"), "person.2")
            case "memory":
                words = switch arg("action") {
                case "add": Words("remember", "Remembering", "Remembered")
                case "search": Words("search memory", "Searching memory", "Searched memory")
                default: Words("use memory", "Using memory", "Used memory")
                }
                (subject, symbol) = (arg("text").isEmpty ? arg("query") : arg("text"), "brain")
            case "browser":
                words = Words("browse", "Browsing", "Browsed")
                (subject, symbol) = (arg("url"), "globe")
            case "skill":
                words = Words("load skill", "Loading skill", "Loaded skill")
                (subject, symbol) = (arg("name"), "book")
            case let name where name.hasPrefix("session_"):
                words = Words("use sessions", "Using sessions", "Used sessions")
                symbol = "rectangle.stack"
            case let name where name.hasPrefix("mcp__"):
                words = Words("call", "Calling", "Called")
                (subject, symbol) = (name.split(separator: "_").last.map(String.init) ?? name, "puzzlepiece.extension")
            default:
                words = Words("use \(call.name)", "Using \(call.name)", "Used \(call.name)")
            }
        }
    }

    /// The verb for the call's state, claiming no more than it shows.
    private static func verb(_ tool: ToolItem, _ words: Words) -> String {
        if tool.awaitsDecision {
            return "Wants to \(words.attempt)"
        }
        if tool.approved == false {
            return "Denied: \(words.attempt)"
        }
        if tool.skipped {
            return "Skipped \(words.active.lowercased())"
        }
        if tool.failed || tool.interrupted {
            return "Attempted to \(words.attempt)"
        }
        guard tool.result != nil else { return words.active }
        // a shell run proves it ran only with an exit code; a command still
        // running when the tool returned went to the background.
        let action = tool.call.arguments["action"]?.string ?? ""
        if tool.call.name == "shell", ["", "run"].contains(action) {
            if tool.isBackground {
                return "Started"
            }
            if tool.exitCode == nil {
                return "Requested command"
            }
        }
        return words.done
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
        var tallies: [Tally] = []
        for tool in tools {
            let phrase = Tally.phrase(for: tool.call.name)
            if let i = tallies.firstIndex(where: { $0.one == phrase.one }) {
                tallies[i].count += 1
            } else {
                tallies.append(phrase)
            }
        }
        return tallies.map(\.text).joined(separator: ", ").sentenceCased
    }

    /// How many calls of one kind ran, and how to say it.
    struct Tally {
        var one: String
        var many: String
        var count = 1

        var text: String {
            count == 1 ? one : String(format: many, count)
        }

        static func phrase(for tool: String) -> Tally {
            switch tool {
            case "shell": Tally(one: "ran a command", many: "ran %d commands")
            case "read_file": Tally(one: "read a file", many: "read %d files")
            case "write_file", "edit_file": Tally(one: "edited a file", many: "edited %d files")
            case "grep_files", "glob_files": Tally(one: "searched once", many: "searched %d times")
            case "plan": Tally(one: "updated the plan", many: "updated the plan")
            case "subagent": Tally(one: "used an agent", many: "used %d agents")
            default: Tally(one: "used a tool", many: "used %d tools")
            }
        }
    }
}

public extension String {
    /// The first letter in upper case, the rest as written.
    var sentenceCased: String {
        prefix(1).uppercased() + dropFirst()
    }
}
