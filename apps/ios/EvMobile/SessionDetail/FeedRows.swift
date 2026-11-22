import EvKit
import SwiftUI

struct FeedRow: View {
    let item: FeedItem
    let model: SessionModel

    var body: some View {
        switch item.kind {
        case let .user(u):
            UserBubble(item: u, discard: { Task { await model.discard(u.input) } })
        case let .assistant(text):
            MarkdownText(source: text)
                .textSelection(.enabled)
                .padding(.vertical, 2)
        case let .tool(t):
            ApprovalCard(tool: t, model: model)
        case let .question(q):
            QuestionRow(item: q)
        case let .turnEnd(summary):
            TurnEndRow(summary: summary)
        case let .notice(text):
            Text(text).font(.caption).foregroundStyle(.secondary)
        }
    }
}

struct UserBubble: View {
    let item: UserItem
    let discard: () -> Void

    var body: some View {
        HStack {
            Spacer(minLength: 48)
            VStack(alignment: .trailing, spacing: 6) {
                if !item.input.from.isEmpty {
                    Label(fromLabel, systemImage: "arrow.turn.down.right")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }
                Text(item.input.text)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 10)
                    .background(Theme.fillStrong, in: .rect(cornerRadius: 20))
                    .opacity(isDiscarded ? 0.4 : 1)
                    .strikethrough(isDiscarded)
                    .textSelection(.enabled)
                if !item.input.attachments.isEmpty {
                    Label(
                        "\(item.input.attachments.count) image\(item.input.attachments.count == 1 ? "" : "s")",
                        systemImage: "photo"
                    )
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                }
                stateLabel
            }
        }
    }

    private var isDiscarded: Bool {
        if case .discarded = item.state {
            return true
        }
        return false
    }

    private var fromLabel: String {
        switch item.input.from {
        case "parent": "From the parent session"
        case "goal": "Goal"
        case "plan": "Plan"
        case "voice": "Voice"
        case "notification": "Notification"
        default: item.input.from.capitalized
        }
    }

    @ViewBuilder
    private var stateLabel: some View {
        switch item.state {
        case .queued:
            HStack(spacing: 8) {
                Label("Queued", systemImage: "clock")
                Button(action: discard) { Text("Withdraw").hitTarget() }
                    .buttonStyle(.borderless)
            }
            .font(.caption2)
            .foregroundStyle(.secondary)
        case let .discarded(reason):
            Text(reason.isEmpty ? "Withdrawn" : reason)
                .font(.caption2)
                .foregroundStyle(.secondary)
        case .delivered:
            EmptyView()
        }
    }
}

/// A run of tool calls as one quiet line; tap to see each call.
struct ToolGroupRow: View {
    let tools: [ToolItem]
    @State private var expanded = false

    var body: some View {
        let running = tools.last { $0.isRunning && !$0.isBackground }
        let failed = tools.count { $0.failed || $0.interrupted }
        VStack(alignment: .leading, spacing: 6) {
            Button {
                withAnimation(.snappy(duration: 0.25)) { expanded.toggle() }
            } label: {
                HStack(spacing: 6) {
                    Text(ToolSummary.describe(tools))
                        .lineLimit(1)
                    if failed > 0 {
                        Text("\(failed) failed").foregroundStyle(Theme.failed)
                    }
                    Image(systemName: "chevron.right")
                        .font(.caption2.weight(.semibold))
                        .rotationEffect(.degrees(expanded ? 90 : 0))
                    Spacer(minLength: 0)
                    if running != nil {
                        ProgressView().controlSize(.mini)
                    }
                }
                .font(.footnote)
                .foregroundStyle(.secondary)
                .contentShape(.rect)
                .hitTarget()
            }
            .buttonStyle(.plain)
            // one element that says what ran and how it went, not its parts.
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(([ToolSummary.describe(tools)] as [String?] + [
                failed > 0 ? "\(failed) failed" : nil,
                running != nil ? "still running" : nil,
            ]).compactMap(\.self).joined(separator: ", "))
            .accessibilityValue(expanded ? "Expanded" : "Collapsed")
            .accessibilityHint(expanded ? "Hides the calls" : "Shows each call")

            if expanded {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(tools, id: \.call.id) { ToolLine(tool: $0) }
                }
                .padding(.leading, 2)
                .transition(.opacity)
            } else if let running {
                // what runs now, so a glance shows progress without detail.
                let p = ToolPresentation(running)
                Text("\(p.verb) \(p.subject)")
                    .font(.caption.monospaced())
                    .foregroundStyle(.tertiary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .contentTransition(.opacity)
            }
        }
    }
}

/// One tool call on one line; tap for its arguments and output.
struct ToolLine: View {
    let tool: ToolItem
    @State private var expanded = false

    var body: some View {
        let p = ToolPresentation(tool)
        VStack(alignment: .leading, spacing: 6) {
            Button {
                withAnimation(.snappy(duration: 0.25)) { expanded.toggle() }
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: p.symbol)
                        .font(.caption)
                        .frame(width: 16)
                        .foregroundStyle(.secondary)
                    Text(p.verb)
                        .font(.footnote)
                        .foregroundStyle(.primary)
                        .layoutPriority(1)
                    if !p.subject.isEmpty {
                        Text(p.subject)
                            .font(.footnote.monospaced())
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    Spacer(minLength: 4)
                    ToolState(tool: tool, outcome: p.outcome)
                }
                .padding(.vertical, 5)
                .contentShape(.rect)
                .hitTarget()
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(p.verb) \(p.subject)")
            .accessibilityValue(tool.failed || tool.interrupted ? "Failed" : tool.isRunning ? "Running" : "")
            .accessibilityHint(expanded ? "Hides the input and output" : "Shows the input and output")
            if expanded {
                ToolDetails(tool: tool, output: p.outcome.output)
                    .transition(.opacity)
            }
        }
    }
}

/// A call that waits for a decision, which is never folded away.
struct ApprovalCard: View {
    let tool: ToolItem
    let model: SessionModel

    var body: some View {
        // the decision itself lives in the bottom bar, always in reach;
        // here the call is only marked as the one that waits.
        ToolLine(tool: tool)
            .padding(.horizontal, 10)
            .padding(.vertical, 4)
            .background(Theme.waiting.opacity(0.12), in: .rect(cornerRadius: 12))
    }
}

struct ToolState: View {
    let tool: ToolItem
    /// The result as the row decoded it, so this does not decode again.
    let outcome: ToolOutcome

    var body: some View {
        Group {
            if tool.awaitsDecision {
                Image(systemName: "hand.raised.fill").foregroundStyle(Theme.waiting)
            } else if tool.isRunning {
                ProgressView().controlSize(.mini)
            } else if tool.approved == false || tool.failed || tool.interrupted {
                Image(systemName: "xmark").foregroundStyle(Theme.failed)
            } else if outcome.isBackground {
                Image(systemName: "play").foregroundStyle(.secondary)
                    .accessibilityLabel("Started in the background")
            } else if let code = outcome.exitCode, code != 0 {
                Text("exit \(code)").font(.caption2.monospaced()).foregroundStyle(Theme.waiting)
            }
        }
        .font(.caption2.weight(.semibold))
    }
}

struct ToolDetails: View {
    let tool: ToolItem
    /// The output the row already decoded from the result.
    let output: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let effect = tool.approval?.effect, !effect.isEmpty {
                Text(effect).font(.caption).foregroundStyle(.secondary)
            }
            if tool.call.arguments != .null {
                MonoBox(title: "Input", text: argumentsText)
            }
            if let output, !output.isEmpty {
                MonoBox(title: "Output", text: output)
            }
        }
        .padding(.leading, 24)
    }

    private var argumentsText: String {
        // a shell command reads better as the command itself.
        if tool.call.name == "shell", let command = tool.call.arguments["command"]?.string {
            return "$ " + command
        }
        return tool.call.arguments.prettyText
    }
}

/// A tool's input or output: a few lines inline, the rest in a sheet,
/// so a long log does not stretch the feed or make it heavy to scroll.
struct MonoBox: View {
    let title: String
    let text: String
    @State private var showingAll = false

    private static let inlineLines = 8

    /// How many lines the text has, and where its last few begin: a scan
    /// of its bytes rather than a split, which would copy every line of a
    /// long log on each body.
    private static func lines(of text: String) -> (count: Int, tail: String.Index) {
        let bytes = text.utf8
        var count = 1
        var tail = text.startIndex
        var i = bytes.endIndex
        while i > bytes.startIndex {
            let newline = bytes.index(before: i)
            i = newline
            // "\r\n" is one Character, which a split on "\n" keeps whole.
            guard bytes[newline] == 0x0A,
                  newline == bytes.startIndex || bytes[bytes.index(before: newline)] != 0x0D
            else { continue }
            if count == inlineLines {
                tail = bytes.index(after: newline)
            }
            count += 1
        }
        return (count, tail)
    }

    var body: some View {
        let lines = Self.lines(of: text)
        let long = lines.count > Self.inlineLines
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(title.uppercased())
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.tertiary)
                Spacer()
                if long {
                    Button { showingAll = true } label: { Text("Show All \(lines.count) Lines").hitTarget() }
                        .font(.caption2.weight(.medium))
                        .buttonStyle(.borderless)
                }
            }
            ScrollView(.horizontal, showsIndicators: false) {
                Text(long ? String(text[lines.tail...]) : text)
                    .font(.system(.caption, design: .monospaced))
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.fill, in: .rect(cornerRadius: 10))
        .sheet(isPresented: $showingAll) {
            FullText(title: title, text: text)
        }
    }
}

/// All of a long output, scrollable both ways, selectable, and copyable.
struct FullText: View {
    let title: String
    let text: String
    @Environment(\.dismiss) private var dismiss
    @State private var copied = false
    /// The reading size, kept between sheets; a pinch changes it.
    @AppStorage("output.fontSize") private var size = FullText.standardSize
    /// The pinch in progress, applied on top of `size` until it ends.
    @GestureState private var pinch = 1.0

    private static let standardSize = 13.0

    /// The text in pieces small enough to draw, wrapped once per text
    /// rather than on every body: a pinch redraws each frame.
    @State private var chunks: [String] = []

    private static let sizes = 9.0 ... 28.0

    /// Lines longer than 200 characters, such as one-line json, wrap;
    /// then 80 lines a piece. off the main actor, since a large log
    /// takes a while to split.
    @concurrent nonisolated static func chunks(of text: String) async -> [String] {
        var lines: [Substring] = []
        for line in text.split(separator: "\n", omittingEmptySubsequences: false) {
            // walk each line once; offsetting from its start for every
            // piece would be quadratic on a long line.
            var start = line.startIndex
            repeat {
                let end = line.index(start, offsetBy: 200, limitedBy: line.endIndex) ?? line.endIndex
                lines.append(line[start ..< end])
                start = end
            } while start < line.endIndex
        }
        return stride(from: 0, to: lines.count, by: 80)
            .map { lines[$0 ..< min($0 + 80, lines.count)].joined(separator: "\n") }
    }

    var body: some View {
        // the pinch scales what is drawn, which costs nothing per frame;
        // the font size changes once, when it ends, so text stays sharp.
        let shown = min(max(size * pinch, Self.sizes.lowerBound), Self.sizes.upperBound)
        NavigationStack {
            ScrollView([.vertical, .horizontal]) {
                // chunks of lines, lazily: one text of a long log outgrows
                // what a single view can draw and comes out blank.
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(chunks.indices, id: \.self) { i in
                        Text(chunks[i])
                            .font(.system(size: size, design: .monospaced))
                            .fixedSize()
                    }
                }
                .textSelection(.enabled)
                .padding()
                .scaleEffect(shown / size, anchor: .topLeading)
            }
            .task(id: text) { chunks = await Self.chunks(of: text) }
            .simultaneousGesture(
                MagnifyGesture()
                    .updating($pinch) { value, state, _ in state = value.magnification }
                    .onEnded { value in
                        size = min(max(size * value.magnification, Self.sizes.lowerBound), Self.sizes.upperBound)
                    }
            )
            .onTapGesture(count: 2) {
                withAnimation(.snappy) { size = Self.standardSize }
            }
            .sensoryFeedback(.selection, trigger: size)
            .background(Theme.background)
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") { dismiss() }
                }
                ToolbarItem(placement: .primaryAction) {
                    Button(copied ? "Copied" : "Copy", systemImage: copied ? "checkmark" : "doc.on.doc") {
                        UIPasteboard.general.string = text
                        copied = true
                    }
                    .contentTransition(.symbolEffect(.replace))
                }
            }
            .sensoryFeedback(.success, trigger: copied)
        }
        .presentationDetents([.medium, .large])
        .presentationBackgroundInteraction(.enabled(upThrough: .medium))
    }
}

/// Approve or deny inline, where the call is.
/// The step-in card for a call that waits: what it would do, and the
/// two answers, in the bottom bar where they cannot scroll away.
struct ApprovalPrompt: View {
    let approval: Approval
    let model: SessionModel
    /// Called once the server took an approval. the bar plays its haptic,
    /// since this card may be gone by the time the answer is in.
    let approved: () -> Void
    @State private var working = false
    @State private var denied = 0

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label("Wants to use \(approval.tool)", systemImage: "hand.raised.fill")
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(Theme.waiting)
            if !approval.effect.isEmpty {
                Text(approval.effect)
                    .font(.callout.monospaced())
                    .lineLimit(5)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack(spacing: 10) {
                Button(role: .destructive) {
                    decide(false)
                } label: {
                    Label("Deny", systemImage: "xmark")
                        .frame(maxWidth: .infinity)
                }
                // filled, not glass: glass stays on the card around them.
                .buttonStyle(.bordered)
                Button {
                    decide(true)
                } label: {
                    Label("Approve", systemImage: "checkmark")
                        .foregroundStyle(Theme.onAccent)
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
            }
            .buttonBorderShape(.capsule)
            .controlSize(.large)
            // an approval replayed from history may already be decided
            // further on; act only on the one that waits now.
            .disabled(working || !live)
        }
        .padding(14)
        .glassEffect(.regular, in: .rect(cornerRadius: 22))
        .sensoryFeedback(.impact(weight: .medium), trigger: denied)
    }

    private var live: Bool {
        model.caughtUp && model.state.pendingApproval?.id == approval.id
    }

    private func decide(_ approved: Bool) {
        guard live else { return }
        working = true
        if !approved {
            denied += 1
        }
        Task {
            await model.decide(approval, approved: approved)
            // success is the server's to say, not the tap's.
            if approved, model.error == nil {
                self.approved()
            }
            working = false
        }
    }
}

struct QuestionRow: View {
    let item: QuestionItem

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Label("Question", systemImage: "questionmark.bubble")
                .font(.caption.weight(.semibold))
                .foregroundStyle(Theme.waiting)
            ForEach(Array(item.question.questions.enumerated()), id: \.offset) { i, q in
                VStack(alignment: .leading, spacing: 4) {
                    Text(inlineMarkdown(q.question)).font(.subheadline.weight(.medium))
                    if let answer = item.answer, i < answer.answers.count {
                        Text(describe(q, answer.answers[i]))
                            .font(.callout)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            if let answer = item.answer, answer.answers.isEmpty {
                Text(answer.reason.isEmpty ? "Withdrawn" : "Withdrawn: \(answer.reason)")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } else if item.answer == nil {
                Text("Waiting for your answer")
                    .font(.caption)
                    .foregroundStyle(Theme.waiting)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.waiting.opacity(0.1), in: .rect(cornerRadius: 14))
    }

    private func describe(_ q: Query, _ r: Reply) -> String {
        let titles = r.options.compactMap { $0 < q.options.count ? q.options[$0].title : nil }
        return (titles + (r.text.isEmpty ? [] : [r.text])).joined(separator: ", ")
    }
}

struct TurnEndRow: View {
    let summary: TurnSummary

    var body: some View {
        HStack(spacing: 6) {
            Rectangle().fill(.quaternary).frame(height: 1)
            Group {
                switch summary.end.status {
                case "error":
                    Label(
                        summary.end.error.isEmpty ? "Turn failed" : summary.end.error,
                        systemImage: "exclamationmark.triangle.fill"
                    )
                    .foregroundStyle(Theme.failed)
                case "interrupted":
                    Label("Stopped", systemImage: "stop.circle")
                        .fixedSize()
                default:
                    // short enough to keep whole; the rules give way.
                    Text(done)
                        .fixedSize()
                }
            }
            .font(.caption2)
            .foregroundStyle(.secondary)
            .lineLimit(2)
            .fixedSize(horizontal: false, vertical: true)
            Rectangle().fill(.quaternary).frame(height: 1)
        }
        .padding(.vertical, 4)
    }

    /// What a person asks of a finished turn: how long, and what changed.
    private var done: String {
        var parts = [summary.seconds.map { "Worked for \(Self.duration($0))" } ?? "Done"]
        switch summary.editedFiles {
        case 0: break
        case 1: parts.append("edited 1 file")
        default: parts.append("edited \(summary.editedFiles) files")
        }
        return parts.joined(separator: " · ")
    }

    /// "45s", "2m 13s", or "1h 4m": short enough for one line.
    static func duration(_ seconds: Double) -> String {
        let total = Int(seconds.rounded())
        let (h, m, s) = (total / 3600, total / 60 % 60, total % 60)
        if h > 0 {
            return "\(h)h \(m)m"
        }
        return m > 0 ? "\(m)m \(s)s" : "\(s)s"
    }
}
