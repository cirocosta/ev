import EvKit
import SwiftUI

/// A `plan` call as the checklist it set: its title, how far it got, and
/// each step with a mark for where it stands. Tap to fold the steps.
struct PlanLine: View {
    let plan: Checklist
    @State private var open = true
    /// The symbols' column grows with the text, so large type keeps them apart.
    @ScaledMetric(relativeTo: .footnote) private var glyph: CGFloat = 16
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let done = plan.steps.count { $0.status == .done }
        VStack(alignment: .leading, spacing: Space.item) {
            Button {
                withAnimation(Motion.toggle(reduceMotion)) { open.toggle() }
            } label: {
                HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                    Image(systemName: "checklist")
                        .font(.caption)
                        .frame(width: glyph)
                        .foregroundStyle(Theme.inkDim)
                    Text(plan.title.isEmpty ? "Plan" : "Plan: \(plan.title)")
                        .font(.footnote)
                        .foregroundStyle(Theme.ink)
                        .lineLimit(2)
                    Text("\(done) of \(plan.steps.count) done")
                        .font(.footnote)
                        .monospacedDigit()
                        .foregroundStyle(Theme.inkDim)
                        .fixedSize()
                    Image(systemName: "chevron.right")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(Theme.inkDim)
                        .rotationEffect(.degrees(open ? 90 : 0))
                    Spacer(minLength: 0)
                }
                .padding(.vertical, 5)
                .contentShape(.rect)
                .hitTarget()
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Plan \(plan.title), \(done) of \(plan.steps.count) done")
            .accessibilityValue(open ? "Expanded" : "Collapsed")
            if open {
                VStack(alignment: .leading, spacing: Space.item) {
                    ForEach(Array(plan.steps.enumerated()), id: \.offset) { _, step in
                        PlanStepRow(step: step)
                    }
                }
                .padding(.leading, Space.block)
                .overlay(alignment: .leading) { TraceRule() }
                .padding(.leading, 7)
                .transition(.opacity)
            }
        }
    }
}

/// One step of a plan: a circle, a dot in it while it is worked on, a
/// check once done.
struct PlanStepRow: View {
    let step: Checklist.Step
    @ScaledMetric(relativeTo: .footnote) private var glyph: CGFloat = 16

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Space.close) {
            Image(systemName: symbol)
                .font(.footnote)
                .foregroundStyle(step.status == .working ? AnyShapeStyle(.tint) : AnyShapeStyle(Theme.inkDim))
                .frame(width: glyph)
            Text(step.text)
                .font(.footnote)
                .foregroundStyle(step.status == .working ? Theme.ink : Theme.inkDim)
                .fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityElement(children: .combine)
        .accessibilityValue(step.status == .done ? "Done" : step.status == .working ? "In progress" : "To do")
    }

    private var symbol: String {
        switch step.status {
        case .done: "checkmark.circle"
        case .working: "circle.dotted.circle"
        case .pending: "circle"
        }
    }
}

/// A call to a subagent: its task and how it stands, and the way into the
/// child session, which opens as a page of its own. Holding it shows the
/// raw input and output.
struct SubagentLine: View {
    let tool: ToolItem
    let agent: SubagentCall
    @State private var details = false
    @ScaledMetric(relativeTo: .footnote) private var glyph: CGFloat = 16
    @Environment(\.openSession) private var openSession
    @Environment(\.sessionServer) private var server
    @Environment(\.subagentPlaces) private var places
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: Space.item) {
            Button(action: open) {
                HStack(spacing: Space.close) {
                    Image(systemName: "person.2")
                        .font(.caption)
                        .frame(width: glyph)
                        .foregroundStyle(Theme.inkDim)
                    VStack(alignment: .leading, spacing: Space.hair) {
                        Text(headline)
                            .font(.footnote)
                            .foregroundStyle(Theme.ink)
                            .lineLimit(2)
                        if let caption {
                            Text(caption)
                                .font(.caption)
                                .foregroundStyle(agent.phase == .failed ? Theme.failed : Theme.inkDim)
                                .lineLimit(2)
                        }
                    }
                    Spacer(minLength: 4)
                    if agent.phase == .waiting {
                        ProgressView().controlSize(.mini)
                    }
                    if target != nil {
                        Image(systemName: "chevron.right")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(Theme.inkDim)
                    }
                }
                .padding(.vertical, 5)
                .contentShape(.rect)
                .hitTarget()
            }
            .buttonStyle(.plain)
            .contextMenu {
                if target != nil {
                    Button("Open Agent's Session", systemImage: "arrow.up.forward.square", action: open)
                }
                Button(details ? "Hide Input and Output" : "Show Input and Output", systemImage: "curlybraces") {
                    withAnimation(Motion.toggle(reduceMotion)) { details.toggle() }
                }
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel([headline, caption].compactMap(\.self).joined(separator: ", "))
            .accessibilityHint(target != nil ? "Opens the agent's session" : "")
            .accessibilityAddTraits(target != nil ? .isButton : [])
            if details {
                ToolDetails(tool: tool)
                    .transition(.opacity)
            }
        }
    }

    /// The child session, when this machine is known to hold it.
    private var target: SessionRef? {
        guard let server, let id = agent.localChild(places: places) else { return nil }
        return SessionRef(server: server, id: id)
    }

    private func open() {
        if let target {
            openSession?(target)
        }
    }

    private var headline: String {
        switch agent.phase {
        case .scheduled: agent.task.isEmpty ? "Started an agent" : agent.task
        case .waiting: "Waiting for agent"
        case .finished: "Agent finished"
        case .failed: agent.task.isEmpty ? "Agent failed" : agent.task
        }
    }

    private var caption: String? {
        let place = agent.machine.isEmpty ? nil : "on \(agent.machine)"
        switch agent.phase {
        case .scheduled: return ["Agent started", place].compactMap(\.self).joined(separator: " ")
        case .waiting: return place
        case .finished: return agent.result ?? place
        case .failed: return tool.result
            .flatMap { $0.split(separator: "\n", maxSplits: 1).first.map { String($0.prefix(120)) } }
            .map { String($0.prefix(120)) }
        }
    }
}

/// The thin line down the left of a run's calls or a plan's steps, which
/// ties them to the line they open from.
struct TraceRule: View {
    var body: some View {
        Rectangle()
            .fill(Theme.border)
            .frame(width: 1)
            .padding(.vertical, Space.hair)
            .accessibilityHidden(true)
    }
}

/// A model request's reasoning: when the provider summarized it, a line
/// that opens onto the summary, with the time to first output beside it;
/// otherwise only that time, as a plain line.
struct ThinkingRow: View {
    let item: ThinkingItem
    @State private var open: Bool
    /// The summary's blocks, prepared off the main actor on first open.
    @State private var blocks: [MarkdownBlock]?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(item: ThinkingItem, open: Bool = false) {
        self.item = item
        _open = State(initialValue: open)
    }

    var body: some View {
        if let summary = item.summary {
            VStack(alignment: .leading, spacing: Space.item) {
                Button {
                    withAnimation(Motion.toggle(reduceMotion)) { open.toggle() }
                } label: {
                    HStack(alignment: .firstTextBaseline, spacing: Space.item) {
                        Text("Reasoning summary")
                        Image(systemName: "chevron.right")
                            .font(.caption2.weight(.semibold))
                            .rotationEffect(.degrees(open ? 90 : 0))
                        Text(ThinkingLabel.firstOutput(item.seconds).lowercased())
                            .font(.meta)
                            .foregroundStyle(Theme.faint)
                        Spacer(minLength: 0)
                    }
                    .font(.aside)
                    .foregroundStyle(Theme.inkDim)
                    .contentShape(.rect)
                    .hitTarget()
                }
                .buttonStyle(.plain)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Reasoning summary, \(ThinkingLabel.firstOutput(item.seconds).lowercased())")
                .accessibilityValue(open ? "Expanded" : "Collapsed")
                .accessibilityHint(open ? "Hides the summary" : "Shows the summary")
                if open {
                    Group {
                        if let blocks {
                            VStack(alignment: .leading, spacing: Space.block) {
                                ForEach(Array(blocks.enumerated()), id: \.offset) { _, block in
                                    MarkdownText.row(block)
                                }
                            }
                        } else {
                            ProgressView().controlSize(.small)
                        }
                    }
                    .font(.subheadline)
                    .foregroundStyle(Theme.inkDim)
                    .padding(.leading, Space.block)
                    .overlay(alignment: .leading) { TraceRule() }
                    .padding(.leading, 7)
                    .transition(.opacity)
                    // parsed off the main actor, once: a long summary costs
                    // the tap nothing.
                    .task {
                        if blocks == nil {
                            blocks = await Task.detached(priority: .userInitiated) { MarkdownBlock.cached(summary) }
                                .value
                        }
                    }
                }
            }
        } else {
            // nothing to open: a plain line, not a disabled control.
            Text(ThinkingLabel.firstOutput(item.seconds))
                .font(.aside)
                .foregroundStyle(Theme.inkDim)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
