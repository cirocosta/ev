import EvKit
import SwiftUI

struct ToolDetails: View {
    let tool: ToolItem
    @State private var decoded: (of: String, output: String?)?
    @State private var encoded: (of: String, arguments: String)?
    @State private var reading: Reading?

    private struct Reading: Identifiable {
        let title: String
        let text: String
        var id: String {
            title
        }
    }

    var body: some View {
        let call = tool.call
        let arguments = Arguments(call)
        let rawArguments = call.arguments != .null
        let fallback = encoded.flatMap { $0.of == call.id ? $0.arguments : nil }
        let output = call.name == "shell"
            ? ToolOutcome.plainOutput(tool.result) ?? decoded.flatMap { $0.of == tool.result ? $0.output : nil }
            : tool.result
        if arguments != nil || rawArguments || tool.result != nil || tool.approval != nil {
            VStack(alignment: .leading, spacing: Space.tight) {
                if let effect = tool.approval?.effect, !effect.isEmpty {
                    Text(effect).font(.caption).foregroundStyle(Theme.inkDim)
                }
                HStack(alignment: .top, spacing: Space.close) {
                    if let arguments {
                        arguments
                    } else if let fallback, !fallback.isEmpty {
                        MonoBox(text: fallback, title: "Arguments")
                    }
                    Spacer(minLength: 0)
                    rawMenu(call: call, arguments: rawArguments)
                }
                if let output, !output.isEmpty {
                    let reason = tool.failed ? directoryError(output, directory: arguments?.directory) : nil
                    if arguments != nil || fallback != nil {
                        Divider()
                    }
                    MonoBox(text: output, title: tool.failed ? "Error" : "Result", error: tool.failed, summary: reason)
                }
            }
            .padding(Space.close)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Theme.fill, in: .rect(cornerRadius: Radius.card))
            .padding(.leading, 24)
            .sheet(item: $reading) { FullText(title: $0.title, text: $0.text) }
            .task(id: tool.result) {
                guard call.name == "shell", let result = tool.result, ToolOutcome.plainOutput(result) == nil else {
                    return
                }
                decoded = await (result, Self.shellOutput(result))
            }
            .task(id: call.id) {
                guard arguments == nil, rawArguments else { return }
                encoded = await (call.id, Self.format(call.arguments))
            }
        }
    }

    private func rawMenu(call: ToolCall, arguments: Bool) -> some View {
        Menu("Raw Tool Details", systemImage: "ellipsis") {
            if arguments {
                Button("Raw Arguments", systemImage: "curlybraces") {
                    Task { reading = await Reading(title: "Raw Arguments", text: Self.format(call.arguments)) }
                }
            }
            if let result = tool.result {
                Button("Raw Result", systemImage: "doc.plaintext") {
                    reading = Reading(title: "Raw Result", text: result)
                }
            }
        }
        .labelStyle(.iconOnly)
        .font(.footnote.weight(.semibold))
        .foregroundStyle(Theme.inkDim)
        .hitTarget()
        .disabled(!arguments && tool.result == nil)
        .accessibilityHidden(!arguments && tool.result == nil)
    }

    @concurrent private nonisolated static func shellOutput(_ result: String) async -> String? {
        ToolOutcome(result).output
    }

    @concurrent private nonisolated static func format(_ arguments: JSONValue) async -> String {
        arguments.prettyText
    }

    nonisolated static func command(of call: ToolCall) -> String? {
        guard call.name == "shell", let command = call.arguments["command"]?.string else { return nil }
        return "$ " + command
    }

    /// The directory is already visible above this error.
    private func directoryError(_ output: String, directory: String?) -> String? {
        guard let directory, !directory.isEmpty else { return nil }
        let prefix = "error: \(directory): "
        guard output.hasPrefix(prefix) else { return nil }
        let reason = output.dropFirst(prefix.count).trimmingCharacters(in: .newlines)
        return !reason.isEmpty && !reason.contains("\n") ? reason : nil
    }
}

private struct Arguments: View, Equatable {
    let subject: String
    var context: [String] = []
    var directory: String?
    var prose = false

    // Each case follows the argument names of the built-in tool.
    // swiftlint:disable:next function_body_length
    init?(_ call: ToolCall) {
        func get(_ key: String) -> String? {
            call.arguments[key]?.string.flatMap { $0.isEmpty ? nil : $0 }
        }
        func number(_ key: String) -> Int? {
            if case let .number(value)? = call.arguments[key], let exact = Int(exactly: value) {
                return exact
            }
            return nil
        }
        let primary: String?
        switch call.name {
        case "glob_files", "grep_files":
            primary = get("query") ?? get("pattern")
            directory = get("path")
            context = [get("include"), directory].compactMap(\.self)
        case "shell":
            primary = ToolDetails.command(of: call) ?? get("id").map { "Process \($0)" }
            directory = get("cwd")
            context = [directory].compactMap(\.self)
        case "read_file", "write_file", "edit_file":
            primary = get("path")
            if call.name == "read_file", let start = number("start_line") {
                context.append("From line \(start)")
            }
            if call.name == "read_file", let count = number("line_count") {
                context.append("\(count) lines")
            }
        case "experiment":
            primary = get("hypothesis") ?? get("command")
            context = [get("cwd"), get("expected")].compactMap(\.self)
            prose = get("hypothesis") != nil
        case "codemode":
            primary = get("source") ?? get("code") ?? get("program")
        case "subagent":
            primary = get("task") ?? get("session") ?? get("action")
            context = [get("machine")].compactMap(\.self)
            prose = get("task") != nil
        case "memory":
            primary = get("text") ?? get("query") ?? get("reason") ?? get("action")
            context = [get("level") ?? get("scope"), get("id")].compactMap(\.self)
            prose = true
        case "browser":
            primary = get("url") ?? get("selector") ?? get("action")
            context = [get("tab")].compactMap(\.self)
        case "computer":
            primary = get("window") ?? get("title") ?? get("name") ?? get("app") ?? get("ref") ?? get("action")
        case "skill":
            primary = get("location") ?? get("name")
            context = [get("resource")].compactMap(\.self)
        case "record":
            primary = number("duration").map { "\($0) seconds" }
        case "view_artifact":
            primary = get("path") ?? get("ref")
        case "session_list":
            primary = get("scope") ?? get("machine")
        case "session_read":
            primary = get("session") ?? get("report")
        case "session_send":
            primary = get("text")
            prose = true
        case "session_context":
            primary = get("section")
        case "session_update":
            primary = get("title") ?? get("summary")
            prose = true
        case "mcp_search", "rank_evidence":
            primary = get("query")
        case "mcp_select_tool":
            primary = get("tool")
            context = [get("server")].compactMap(\.self)
        case "report_bug":
            primary = get("summary") ?? get("report_id")
            prose = get("summary") != nil
        case "decide":
            primary = get("state")
            prose = true
        case "verify_claim":
            primary = get("claim")
            prose = true
        case "update_goal":
            primary = get("reason") ?? get("status")
            prose = true
        default:
            primary = nil
        }
        guard let primary else { return nil }
        subject = primary
    }

    var body: some View {
        VStack(alignment: .leading, spacing: Space.tight) {
            Text(String(subject.prefix(MonoBox.inlineBytes)))
                .font(prose ? .subheadline : .system(.subheadline, design: .monospaced))
                .foregroundStyle(Theme.ink)
                .lineLimit(6)
                .fixedSize(horizontal: false, vertical: true)
            if !context.isEmpty {
                Text(context.joined(separator: " · "))
                    .font(.footnote)
                    .foregroundStyle(Theme.inkDim)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(.vertical, Space.hair)
        .textSelection(.enabled)
    }
}

/// A bounded preview of a tool result or the arguments of an unknown tool.
struct MonoBox: View {
    let text: String
    let title: String
    var error = false
    var summary: String?
    @State private var showingAll = false

    nonisolated static let inlineLines = 8
    nonisolated static let inlineBytes = 2048

    nonisolated static func tail(of text: String) -> String? {
        Excerpt.tail(of: text, lines: inlineLines, bytes: inlineBytes)
    }

    var body: some View {
        let tail = Self.tail(of: text)
        VStack(alignment: .leading, spacing: Space.tight) {
            if error {
                Label("Error", systemImage: "exclamationmark.circle")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(Theme.failed)
            }
            if error {
                preview(summary ?? tail ?? text).fixedSize(horizontal: false, vertical: true)
            } else {
                ScrollView(.horizontal) { preview(tail ?? text) }
            }
            if tail != nil {
                ShowAllButton { showingAll = true }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .sheet(isPresented: $showingAll) { FullText(title: title, text: text) }
    }

    private func preview(_ excerpt: String) -> some View {
        Text(excerpt)
            .font(.system(.caption, design: .monospaced))
            .textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}
