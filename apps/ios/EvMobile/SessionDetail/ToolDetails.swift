import EvKit
import SwiftUI

struct ToolDetails: View {
    let tool: ToolItem
    @State private var decoded: (of: String, output: String?)?
    @State private var decodedResult: (of: String, content: ToolResultContent?)?
    @State private var showingPendingCall = false
    @State private var reading: Reading?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private struct Reading: Identifiable {
        let title: String
        let text: String
        var id: String {
            title
        }
    }

    var body: some View {
        let call = tool.call
        let result = tool.result
        let candidate = call.name != "shell" && !tool.failed && !tool.interrupted
            && result.map(ToolResultContent.isStructured) == true
        let ready = !candidate || decodedResult?.of == result
        let content = candidate && decodedResult?.of == result ? decodedResult?.content : nil
        let usesResultAsSummary = content?.replacesArguments == true
        let arguments = usesResultAsSummary ? nil : Arguments(call)
        let rawArguments = call.arguments != .null && call.arguments != .object([:])
        let fields = !usesResultAsSummary && arguments == nil ? StructuredFields(call.arguments) : nil
        let output = call.name == "shell"
            ? ToolOutcome.plainOutput(tool.result) ?? decoded.flatMap { $0.of == tool.result ? $0.output : nil }
            : tool.result
        VStack(alignment: .leading, spacing: 0) {
            if ready || showingPendingCall, arguments != nil || rawArguments || result != nil || tool.approval != nil {
                card(
                    arguments: arguments, fields: fields, output: ready ? output : nil,
                    content: content, rawArguments: rawArguments
                )
                .transition(.opacity)
            }
        }
        .task(id: tool.result) {
            guard let result else {
                showingPendingCall = true
                return
            }
            if candidate {
                let prepared = await Self.structuredResult(call.name, result)
                guard !Task.isCancelled else { return }
                withAnimation(Motion.arrive(reduceMotion)) {
                    decodedResult = (result, prepared)
                }
            } else if call.name == "shell", ToolOutcome.plainOutput(result) == nil {
                decoded = await (result, Self.shellOutput(result))
            }
        }
    }

    private func card(
        arguments: Arguments?, fields: StructuredFields?, output: String?, content: ToolResultContent?,
        rawArguments: Bool
    ) -> some View {
        let call = tool.call
        let hasPreview = arguments != nil || fields != nil
        return detailCard {
            VStack(alignment: .leading, spacing: Space.tight) {
                if let effect = tool.approval?.effect, !effect.isEmpty {
                    Text(effect).font(.caption).foregroundStyle(Theme.inkDim)
                }
                if hasPreview {
                    HStack(alignment: .top, spacing: Space.close) {
                        if let arguments {
                            arguments.frame(maxWidth: .infinity, alignment: .leading)
                        } else if let fields {
                            fields
                        }
                        rawMenu(call: call, arguments: rawArguments)
                    }
                }
                if let output, !output.isEmpty {
                    let reason = tool.failed ? directoryError(output, directory: arguments?.directory) : nil
                    if hasPreview {
                        Divider()
                    }
                    HStack(alignment: .top, spacing: Space.close) {
                        if let content {
                            ToolResultSummary(content: content)
                        } else {
                            MonoBox(
                                text: output, title: tool.failed ? "Error" : "Result",
                                error: tool.failed, summary: reason
                            )
                        }
                        if !hasPreview {
                            rawMenu(call: call, arguments: rawArguments)
                        }
                    }
                } else if !hasPreview, rawArguments || tool.result != nil {
                    rawMenu(call: call, arguments: rawArguments)
                        .frame(maxWidth: .infinity, alignment: .trailing)
                }
            }
        }
    }

    private func detailCard(@ViewBuilder _ content: () -> some View) -> some View {
        content()
            .padding(Space.close)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Theme.fill, in: .rect(cornerRadius: Radius.card))
            .sheet(item: $reading) { FullText(title: $0.title, text: $0.text) }
    }

    private func rawMenu(call: ToolCall, arguments: Bool) -> some View {
        Menu {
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
        } label: {
            Image(systemName: "ellipsis")
                .font(.footnote.weight(.semibold))
                .foregroundStyle(Theme.inkDim)
                .frame(width: 44, height: 44, alignment: .topTrailing)
                .padding(.top, Space.hair)
                .contentShape(.rect)
        }
        .accessibilityLabel("Raw Tool Details")
    }

    @concurrent private nonisolated static func shellOutput(_ result: String) async -> String? {
        ToolOutcome(result).output
    }

    @concurrent private nonisolated static func structuredResult(_ tool: String, _ result: String) async
        -> ToolResultContent?
    {
        ToolResultContent(tool: tool, result: result)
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

/// A bounded view of a structured tool payload; its full tree stays in the menu.
struct StructuredFields: View {
    private static let limit = 6
    private let fields: [(key: String, value: JSONValue)]
    private let remaining: Int
    private let rawItem: String

    init?(_ arguments: JSONValue, rawItem: String = "Raw Arguments") {
        self.rawItem = rawItem
        switch arguments {
        case .null, .object([:]):
            return nil
        case let .object(values):
            fields = values.keys.sorted().prefix(Self.limit).compactMap { key in
                values[key].map { (key, $0) }
            }
            remaining = values.count - fields.count
        default:
            fields = [("Value", arguments)]
            remaining = 0
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: Space.close) {
            ForEach(fields, id: \.key) { field in
                ViewThatFits(in: .horizontal) {
                    HStack(alignment: .firstTextBaseline, spacing: Space.block) {
                        label(field.key).fixedSize()
                        Spacer(minLength: 0)
                        value(field.value).fixedSize()
                    }
                    VStack(alignment: .leading, spacing: Space.hair) {
                        label(field.key)
                        value(field.value)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            if remaining > 0 {
                Text("\(remaining) more in \(rawItem)")
                    .font(.meta)
                    .foregroundStyle(Theme.inkDim)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.vertical, Space.hair)
        .textSelection(.enabled)
    }

    private func label(_ key: String) -> some View {
        Text(key.isEmpty ? "Unnamed field" : String(key.prefix(120)))
            .font(.footnote.weight(.semibold))
            .foregroundStyle(Theme.inkDim)
            .lineLimit(2)
    }

    private func value(_ value: JSONValue) -> some View {
        Text(description(of: value))
            .font(.system(.footnote, design: .monospaced))
            .foregroundStyle(Theme.ink)
            .lineLimit(4)
    }

    private func description(of value: JSONValue) -> String {
        switch value {
        case .null: "None"
        case let .bool(flag): flag ? "True" : "False"
        case let .number(number): Int(exactly: number).map(String.init) ?? String(number)
        case .string(""): "Empty text"
        case let .string(text): String(text.prefix(512))
        case let .array(items): items.count == 1 ? "1 item" : "\(items.count) items"
        case let .object(fields): fields.count == 1 ? "1 field" : "\(fields.count) fields"
        }
    }
}

private struct Arguments: View {
    let subject: String
    var context: [String] = []
    var directory: String?
    var prose = false
    var terminal = false
    @Environment(\.dynamicTypeSize) private var typeSize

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
            terminal = true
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
                .font(prose ? .aside : .footnote.monospaced())
                .foregroundStyle(Theme.ink)
                .lineLimit(terminal ? 2 : 6)
                .truncationMode(terminal ? .middle : .tail)
                .fixedSize(horizontal: false, vertical: true)
            if !context.isEmpty {
                Text(context.joined(separator: " · "))
                    .font(.footnote)
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(terminal ? (typeSize.isAccessibilitySize ? 2 : 1) : nil)
                    .truncationMode(terminal ? .middle : .tail)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(.vertical, Space.hair)
        .textSelection(.enabled)
    }
}

/// A bounded preview of a tool result.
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
                Label {
                    Text("Error").foregroundStyle(Theme.inkDim)
                } icon: {
                    Image(systemName: "exclamationmark.circle").foregroundStyle(Theme.failed)
                }
                .font(.eyebrow)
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
            .font(.system(.footnote, design: .monospaced))
            .textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}
