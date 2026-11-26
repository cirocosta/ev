import Foundation

/// How a tool row reads: a verb for its state, what it acted on, and an
/// SF Symbol. The wording follows crates/ev-live/src/row/tools.rs.
public struct ToolPresentation: Sendable, Equatable {
    public var verb: String
    public var subject: String
    public var symbol: String
    /// How the call went, without decoding its result: a line is made
    /// for every call of a run that opens.
    public var status: ToolStatus

    public init(_ tool: ToolItem) {
        let kind = Kind(tool.call)
        symbol = kind.symbol
        subject = String(Self.firstLine(of: kind.subject).line)
        status = tool.status
        verb = Self.verb(tool, kind.words, status)
    }

    /// A call in a few words, without reading its result: for a glance,
    /// where the row that opens says exactly how it went.
    public static func headline(_ tool: ToolItem) -> String {
        let kind = Kind(tool.call)
        let verb = tool.isRunning ? kind.words.active : kind.words.done
        let subject = firstLine(of: kind.subject).line
        return subject.isEmpty ? verb : "\(verb) \(subject)"
    }

    /// The first line of `text` that is not empty, and how many of its
    /// characters were looked at: no more than that line's. A shell
    /// command can be a script of many KiB, and a run that opens makes a
    /// line for each of its calls; splitting it made every line of it.
    static func firstLine(of text: String) -> (line: Substring, examined: Int) {
        var examined = 0
        var start = text.startIndex
        while start < text.endIndex, text[start] == "\n" {
            start = text.index(after: start)
            examined += 1
        }
        var end = start
        while end < text.endIndex, text[end] != "\n" {
            end = text.index(after: end)
            examined += 1
        }
        return (text[start ..< end], examined)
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
            case "get_goal":
                words = Words("check the goal", "Checking the goal", "Checked the goal")
                symbol = "flag"
            case "update_goal":
                // what the model says of the goal it works toward.
                words = switch arg("status") {
                case "complete": Words("finish the goal", "Finishing the goal", "Marked the goal done")
                case "blocked": Words("stop the goal", "Stopping the goal", "Marked the goal blocked")
                default: Words("update the goal", "Updating the goal", "Updated the goal")
                }
                (subject, symbol) = (arg("reason"), "flag")
            case "present_plan":
                words = Words("present the plan", "Presenting the plan", "Presented the plan")
                symbol = "list.bullet.clipboard"
            case "subagent":
                let waits = arg("task").isEmpty
                words = waits
                    // the agent is named in the words: a local one has no
                    // machine, and the line read "Waiting for" alone.
                    ? Words("wait for agent", "Waiting for agent", "Waited for agent")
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
                (subject, symbol) = (arg("location").isEmpty ? arg("name") : arg("location"), "book")
            case "session_self":
                words = Words("check session settings", "Checking session settings", "Checked session settings")
                symbol = "desktopcomputer"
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
    private static func verb(_ tool: ToolItem, _ words: Words, _ outcome: ToolStatus) -> String {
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
            if outcome.isBackground {
                return "Started"
            }
            if outcome.exitCode == nil {
                return "Requested command"
            }
        }
        return words.done
    }
}

/// What a tool's result says, from one decode: a shell result is a JSON
/// observation that can run to hundreds of kilobytes. For the row that
/// shows the output; a line that only says how the call went reads a
/// `ToolStatus`, which decodes nothing.
public struct ToolOutcome: Sendable, Equatable {
    /// The output a person reads: a shell result's `output` when the
    /// result is the shell tool's JSON observation, else the text.
    public var output: String?
    /// The exit code of a finished shell command, when the result says.
    public var exitCode: Int?
    /// A shell command that still ran when the tool returned, so the
    /// turn went on without its exit code.
    public var isBackground = false

    public init(_ result: String?) {
        output = result
        guard let result, result.hasPrefix("{"),
              let value = try? JSONDecoder().decode(JSONValue.self, from: Data(result.utf8))
        else { return }
        if let id = value["id"]?.string, !id.isEmpty {
            output = value["output"]?.string ?? ""
        }
        if case let .number(n)? = value["exit_code"] {
            exitCode = Int(n)
        }
        isBackground = value["running"] == .bool(true)
    }

    /// The output of a result that is its own output, with nothing to
    /// decode: any that is not a JSON object. Nil for one that is, and
    /// for no result.
    public static func plainOutput(_ result: String?) -> String? {
        guard let result, !result.hasPrefix("{") else { return nil }
        return result
    }
}

public extension ToolItem {
    /// How the call went, for its line: what the server recorded of it,
    /// which reads nothing of the result; from a server that records
    /// none, a bounded part of the result.
    var status: ToolStatus {
        recorded ?? ToolStatus(result)
    }

    var isBackground: Bool {
        status.isBackground
    }

    /// Waits for a person's decision.
    var awaitsDecision: Bool {
        approval != nil && approved == nil
    }

    /// The model's intent as a row shows it: only on the first call its
    /// preamble labels, so a run split around a waiting call says it once.
    var intent: String? {
        leads ? preamble : nil
    }
}

/// What the feed shows: messages as they are, with successive calls and
/// reasoning folded together. A call waiting for a decision stands alone.
public enum FeedBlock: Identifiable, Sendable {
    case item(FeedItem)
    case work(id: String, WorkRun)

    public var id: String {
        switch self {
        case let .item(i): i.id
        case let .work(id, _): id
        }
    }
}

public struct WorkRun: Sendable {
    public let items: [FeedItem]

    public var tools: [ToolItem] {
        items.compactMap {
            if case let .tool(tool) = $0.kind {
                tool
            } else {
                nil
            }
        }
    }
}

public extension Transcript {
    var blocks: [FeedBlock] {
        var out: [FeedBlock] = []
        var run: [FeedItem] = []
        // hold attached commentary until we know its first call is visible
        // in the run. An approval card presents its own commentary.
        var pending: [FeedItem] = []
        func flush() {
            guard let first = run.first else { return }
            let id = if case .tool = first.kind {
                "tools-" + first.id
            } else {
                first.id
            }
            out.append(.work(id: id, WorkRun(items: run)))
            run = []
        }
        func flushAtBoundary(approvalIntent: String? = nil) {
            for item in pending {
                if case let .assistant(text) = item.kind, item.isPreamble {
                    flush()
                    var note = item
                    note.isPreamble = text.trimmingCharacters(in: .whitespacesAndNewlines) == approvalIntent
                    out.append(.item(note))
                } else {
                    run.append(item)
                }
            }
            pending = []
            flush()
        }
        for item in items {
            switch item.kind {
            case .thinking:
                pending.append(item)
            case .assistant where item.isPreamble:
                pending.append(item)
            case let .tool(tool) where !tool.awaitsDecision:
                run.append(contentsOf: pending)
                pending = []
                run.append(item)
            case let .tool(tool):
                flushAtBoundary(approvalIntent: tool.intent)
                out.append(.item(item))
            default:
                flushAtBoundary()
                out.append(.item(item))
            }
        }
        flushAtBoundary()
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
            case "get_goal": Tally(one: "checked the goal", many: "checked the goal %d times")
            case "update_goal": Tally(one: "updated the goal", many: "updated the goal")
            case "present_plan": Tally(one: "presented the plan", many: "presented the plan")
            case "session_self": Tally(one: "checked session settings", many: "checked session settings")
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

extension ToolCall {
    init(id: String, name: String) {
        self.id = id
        self.name = name
        arguments = .null
    }
}
