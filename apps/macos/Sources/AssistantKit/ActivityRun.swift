import EvKit
import Foundation

/// A single disclosure between messages. Build the labels while folding
/// the journal so scrolling never has to read tool arguments or results.
package struct ActivityRun: Sendable {
    package struct Line: Identifiable, Equatable, Sendable {
        package let id: String
        package let symbol: String
        package let title: String
        package var subject = ""
        package var note = ""
        package var failed = false
        package var parent: String?
        package var calls = 0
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
                thoughts += 1
                if let heading = group, lines[heading].calls > 0 {
                    group = nil
                }
                let timing = thought.seconds > 0 ? ThinkingLabel.firstOutput(thought.seconds) : ""
                lines.append(Line(
                    id: item.id, symbol: "brain", title: thought.summary ?? "Reasoning",
                    note: timing, parent: group.map { lines[$0].id },
                ))
            case let .tool(tool):
                calls += 1
                if tool.preamble == nil {
                    group = nil
                }
                var line = Self.call(tool, id: item.id, live: live)
                if let group {
                    line.parent = lines[group].id
                    lines[group].calls += 1
                    if line.failed {
                        lines[group].failed = true
                    }
                }
                lines.append(line)
                if line.failed {
                    failures += 1
                }
                unfinished = unfinished || live && tool.isRunning
                if line.note.isEmpty, tool.call.name != "shell" || tool.status.exitCode != nil {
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

    private static func call(_ tool: ToolItem, id: String, live: Bool) -> Line {
        var label = tool
        if tool.isRunning, !live {
            label.interrupted = true
        }
        let shown = ToolPresentation(label)
        var line = Line(id: id, symbol: shown.symbol, title: shown.verb, subject: shown.subject)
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
