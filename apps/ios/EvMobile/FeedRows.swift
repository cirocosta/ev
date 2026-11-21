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
            ToolRow(tool: t, model: model)
        case let .question(q):
            QuestionRow(item: q)
        case let .turnEnd(e):
            TurnEndRow(end: e)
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
                    .foregroundStyle(.white)
                    .background(Color.accentColor.gradient, in: .rect(cornerRadius: 20))
                    .opacity(isDiscarded ? 0.4 : 1)
                    .strikethrough(isDiscarded)
                    .textSelection(.enabled)
                if !item.input.attachments.isEmpty {
                    Label("\(item.input.attachments.count) image\(item.input.attachments.count == 1 ? "" : "s")", systemImage: "photo")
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
                Button("Withdraw", action: discard)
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

struct ToolRow: View {
    let tool: ToolItem
    let model: SessionModel
    @State private var expanded = false

    var body: some View {
        let p = ToolPresentation(tool)
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(.snappy) { expanded.toggle() }
            } label: {
                HStack(spacing: 10) {
                    Image(systemName: p.symbol)
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(tint)
                        .frame(width: 28, height: 28)
                        .background(tint.opacity(0.14), in: .rect(cornerRadius: 8))
                    VStack(alignment: .leading, spacing: 1) {
                        Text(p.verb)
                            .font(.subheadline.weight(.medium))
                            .foregroundStyle(.primary)
                        if !p.subject.isEmpty {
                            Text(p.subject)
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                                .lineLimit(expanded ? 4 : 1)
                                .truncationMode(.middle)
                        }
                    }
                    Spacer(minLength: 4)
                    stateIcon
                    Image(systemName: "chevron.right")
                        .font(.caption2.weight(.bold))
                        .foregroundStyle(.tertiary)
                        .rotationEffect(.degrees(expanded ? 90 : 0))
                }
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .padding(10)

            if tool.awaitsDecision, let approval = tool.approval {
                ApprovalPrompt(approval: approval, model: model)
                    .padding([.horizontal, .bottom], 10)
            } else if let approved = tool.approved {
                Label(approved ? "Approved" : "Denied\(tool.decisionReason.isEmpty ? "" : ": \(tool.decisionReason)")",
                      systemImage: approved ? "checkmark.shield" : "xmark.shield")
                    .font(.caption)
                    .foregroundStyle(approved ? .green : .red)
                    .padding([.horizontal, .bottom], 10)
            }

            if expanded {
                details
                    .padding([.horizontal, .bottom], 10)
                    .transition(.opacity.combined(with: .move(edge: .top)))
            }
        }
        .background(Color(.secondarySystemGroupedBackground), in: .rect(cornerRadius: 14))
        .overlay {
            RoundedRectangle(cornerRadius: 14)
                .strokeBorder(tool.awaitsDecision ? Color.orange.opacity(0.7) : Color.primary.opacity(0.06), lineWidth: tool.awaitsDecision ? 1.5 : 1)
        }
    }

    private var tint: Color {
        if tool.awaitsDecision {
            return .orange
        }
        if tool.failed || tool.interrupted {
            return .red
        }
        if tool.skipped {
            return .gray
        }
        return .accentColor
    }

    @ViewBuilder
    private var stateIcon: some View {
        if tool.awaitsDecision {
            Image(systemName: "hand.raised.fill")
                .foregroundStyle(.orange)
                .symbolEffect(.wiggle, options: .repeat(.periodic(delay: 2)))
        } else if tool.isRunning {
            ProgressView().controlSize(.small)
        } else if tool.failed || tool.interrupted {
            Image(systemName: "xmark.circle.fill").foregroundStyle(.red)
        } else if tool.isBackground {
            Image(systemName: "play.circle")
                .foregroundStyle(.secondary)
                .accessibilityLabel("Started in the background")
        } else if let code = tool.exitCode, code != 0 {
            Text("exit \(code)")
                .font(.caption2.monospaced())
                .foregroundStyle(.orange)
        } else if !tool.skipped {
            Image(systemName: "checkmark.circle.fill").foregroundStyle(.green.opacity(0.8))
        }
    }

    private var details: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let effect = tool.approval?.effect, !effect.isEmpty {
                Text(effect).font(.caption).foregroundStyle(.secondary)
            }
            if tool.call.arguments != .null {
                MonoBox(title: "Arguments", text: argumentsText)
            }
            if let output = tool.output, !output.isEmpty {
                MonoBox(title: "Output", text: String(output.suffix(6000)))
            }
        }
    }

    private var argumentsText: String {
        // a shell command reads better as the command itself.
        if tool.call.name == "shell", let command = tool.call.arguments["command"]?.string {
            return "$ " + command
        }
        return tool.call.arguments.prettyText
    }
}

struct MonoBox: View {
    let title: String
    let text: String

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title.uppercased())
                .font(.caption2.weight(.semibold))
                .foregroundStyle(.tertiary)
            ScrollView(.horizontal, showsIndicators: false) {
                Text(text)
                    .font(.system(.caption, design: .monospaced))
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 320)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.tertiarySystemGroupedBackground), in: .rect(cornerRadius: 10))
    }
}

/// Approve or deny inline, where the call is.
struct ApprovalPrompt: View {
    let approval: Approval
    let model: SessionModel
    @State private var working = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if !approval.effect.isEmpty {
                Text(approval.effect)
                    .font(.callout)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack(spacing: 10) {
                Button(role: .destructive) {
                    decide(false)
                } label: {
                    Label("Deny", systemImage: "xmark")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.glass)
                Button {
                    decide(true)
                } label: {
                    Label("Approve", systemImage: "checkmark")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.glassProminent)
                .tint(.green)
            }
            .controlSize(.large)
            .disabled(working)
        }
    }

    private func decide(_ approved: Bool) {
        working = true
        Task {
            await model.decide(approval, approved: approved)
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
                .foregroundStyle(.orange)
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
                    .foregroundStyle(.orange)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.orange.opacity(0.08), in: .rect(cornerRadius: 14))
    }

    private func describe(_ q: Query, _ r: Reply) -> String {
        let titles = r.options.compactMap { $0 < q.options.count ? q.options[$0].title : nil }
        return (titles + (r.text.isEmpty ? [] : [r.text])).joined(separator: ", ")
    }
}

struct TurnEndRow: View {
    let end: TurnEnd

    var body: some View {
        HStack(spacing: 6) {
            Rectangle().fill(.quaternary).frame(height: 1)
            Group {
                switch end.status {
                case "error":
                    Label(end.error.isEmpty ? "Turn failed" : end.error, systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(.red)
                case "interrupted":
                    Label("Interrupted", systemImage: "stop.circle")
                default:
                    Text(tokens)
                }
            }
            .font(.caption2)
            .foregroundStyle(.secondary)
            .lineLimit(3)
            .fixedSize(horizontal: false, vertical: true)
            Rectangle().fill(.quaternary).frame(height: 1)
        }
        .padding(.vertical, 4)
    }

    private var tokens: String {
        let total = end.usage.inputTokens + end.usage.outputTokens
        guard total > 0 else { return "Done" }
        let n = total >= 1000 ? String(format: "%.1fk", Double(total) / 1000) : "\(total)"
        let cost = end.usage.costUSD > 0 ? String(format: " · $%.3f", end.usage.costUSD) : ""
        return "Done · \(n) tokens\(cost)"
    }
}
