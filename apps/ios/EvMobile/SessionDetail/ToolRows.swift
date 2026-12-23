import EvKit
import SwiftUI

/// A run of calls and reasoning as one line that opens onto the work.
struct ToolGroupRow: View {
    let tools: [ToolItem]
    var items: [FeedItem]?
    /// What the agent said right after the run; see `FeedLine.Content`.
    var after: String?
    /// The journal record of those words; 0 without them.
    var record: UInt64 = 0
    /// The server and session of the run, for its phrase's key.
    var scope: String
    @State private var expanded = false
    /// The phrase that arrived while this row was shown, and for which run.
    @State private var arrived: RunPhrase?
    /// A phrase found on disk after the row was drawn, and for which run:
    /// the row lives on as its run grows, and that phrase is not the
    /// grown run's.
    @State private var known: RunPhrase?
    /// The tally is on its way out, the phrase about to be written.
    @State private var leaving = false
    /// The model is putting this run into words.
    @State private var forming = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.readWhole) private var read

    var body: some View {
        let running = tools.last { $0.isRunning && !$0.isBackground }
        let failed = tools.count { $0.failed || $0.interrupted }
        let key = ToolDigest.key(of: tools, after: after, record: record, scope: scope)
        let fresh = arrived?.text(of: key)
        let intent = tools.first?.intent.flatMap { text in
            tools.dropFirst().allSatisfy { $0.preamble == text && !$0.leads } ? text : nil
        }
        let hasNotes = items?.contains(where: \.isPreamble) ?? false
        let phrase = (expanded && hasNotes ? nil : intent) ?? fresh ?? key.flatMap(ToolSummaries.shared.phrase(of:))
            ?? known?.text(of: key)
        let tally = tools.isEmpty ? "Reasoning" : ToolSummary.describe(tools)
        let titleLines = typeSize.isAccessibilitySize ? 3 : (hasNotes && intent == nil ? 2 : 1)
        // the tally holds the space while a generated phrase is revealed.
        let summary = Text(forming ? tally : phrase ?? tally)
            .opacity(fresh == nil && !leaving ? 1 : 0)
            .blur(radius: leaving ? 3 : 0)
            .shimmering(forming)
            .overlay(alignment: .leading) {
                if let fresh {
                    RevealText(text: Text(fresh), key: fresh)
                }
            }
        let hasReasoning = items?.contains {
            if case .thinking = $0.kind {
                return true
            }
            return false
        } ?? false
        VStack(alignment: .leading, spacing: Space.item) {
            Button {
                withAnimation(Motion.toggle(reduceMotion)) { expanded.toggle() }
            } label: {
                VStack(alignment: .leading, spacing: Space.tight) {
                    HStack(alignment: .firstTextBaseline, spacing: Space.item) {
                        if failed > 0 {
                            let failure = Text("\(failed) failed").foregroundStyle(Theme.failed)
                            ViewThatFits(in: .horizontal) {
                                HStack(alignment: .firstTextBaseline, spacing: Space.item) {
                                    summary.lineLimit(1)
                                    failure
                                }
                                .fixedSize(horizontal: true, vertical: false)
                                // keep the failure after the whole phrase, not beside its first line.
                                VStack(alignment: .leading, spacing: Space.tight) {
                                    summary.lineLimit(phrase == nil || forming ? nil : max(2, titleLines))
                                    failure.fixedSize(horizontal: false, vertical: true)
                                }
                                .fixedSize(horizontal: false, vertical: true)
                            }
                        } else {
                            summary.lineLimit(titleLines)
                        }
                        Image(systemName: "chevron.right")
                            .font(.caption2.weight(.semibold))
                            .rotationEffect(.degrees(expanded ? 90 : 0))
                        Spacer(minLength: 0)
                    }
                    .font(.aside)
                    .foregroundStyle(Theme.inkDim)
                    if !expanded, !hasNotes, tools.count >= ToolDigest.least {
                        peek
                    }
                }
                .contentShape(.rect)
                .hitTarget()
            }
            .buttonStyle(.plain)
            // one element that says what ran and how it went, not its parts.
            .accessibilityElement(children: .ignore)
            // the phrase says what the calls were for, the tally what they were.
            .accessibilityLabel(([phrase.map { "\($0). \(tally)" } ?? tally] as [String?] + [
                failed > 0 ? "\(failed) failed" : nil,
                running != nil ? "still running" : nil,
                hasReasoning && !tools.isEmpty ? "includes reasoning" : nil,
            ]).compactMap(\.self).joined(separator: ", "))
            .accessibilityValue(expanded ? "Expanded" : "Collapsed")
            .accessibilityHint(expanded ? "Hides the work" : "Shows the work")
            .task(id: key) { await put(intoWords: key) }

            if expanded {
                VStack(alignment: .leading, spacing: 2) {
                    if let items {
                        ForEach(items) { item in
                            switch item.kind {
                            case let .tool(tool): ToolLine(tool: tool)
                            case let .thinking(thought): ThinkingRow(item: thought)
                            case let .assistant(text): commentary(text)
                            default: EmptyView()
                            }
                        }
                    } else {
                        ForEach(tools, id: \.call.id) { ToolLine(tool: $0) }
                    }
                }
                .environment(\.subagentPlaces, SubagentCall.places(in: tools))
                .padding(.leading, Space.block)
                .overlay(alignment: .leading) { TraceRule() }
                .padding(.leading, 7)
                .transition(.opacity)
            }
        }
    }

    private func commentary(_ text: String) -> some View {
        Button {
            read?(Reading(title: "Progress Note", text: text))
        } label: {
            Label {
                Text(MarkdownText.styled(String(text.prefix(600)))).lineLimit(3)
            } icon: {
                Image(systemName: "text.bubble")
            }
            .font(.footnote)
            .foregroundStyle(Theme.inkDim)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.vertical, Space.item)
            .frame(minHeight: 44)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityHint("Opens the full progress note")
    }

    /// The run's first calls under its line show what it did at a glance.
    private var peek: some View {
        VStack(alignment: .leading, spacing: Space.hair) {
            ForEach(tools.prefix(2), id: \.call.id) { tool in
                Text(ToolPresentation.headline(tool))
                    .lineLimit(1)
            }
        }
        .font(.meta)
        .foregroundStyle(Theme.inkDim)
        .padding(.leading, Space.block)
        .transition(.opacity)
    }

    /// Asks for the run's phrase once it has settled, and shows it when it
    /// comes. The row keeps its one line throughout.
    private func put(intoWords key: String?) async {
        forming = false
        leaving = false
        guard let key else { return }
        // a phrase kept on disk may land after the row was first drawn:
        // it is shown as one that was always there, not written in.
        await ToolSummaries.shared.loaded()
        // the row may have moved on to another run while the file was read.
        guard !Task.isCancelled else { return }
        if let kept = ToolSummaries.shared.phrase(of: key) {
            known = RunPhrase(key: key, text: kept)
            return
        }
        let held = ToolSummaries.shared.holds(key)
        guard held || ToolSummaries.shared.mayAsk(key) else { return }
        // a row passed in a scroll does not ask: only one that stays. one
        // with a phrase kept only checks it is of this run's prompt.
        guard await stays(unless: held), let digest = await digest() else { return }
        if let kept = ToolSummaries.shared.kept(digest) {
            known = RunPhrase(key: key, text: kept)
            return
        }
        // the phrase kept was of another prompt: asked anew, if the row stays.
        guard !held || ToolSummaries.shared.mayAsk(key), await stays(unless: !held) else { return }
        let text = await ToolSummaries.shared.phrase(for: digest) {
            withAnimation(Motion.toggle(reduceMotion)) { forming = true }
        }
        guard !Task.isCancelled else {
            forming = false
            return
        }
        guard let text else {
            withAnimation(Motion.toggle(reduceMotion)) { forming = false }
            return
        }
        // the tally leaves, then the phrase is written where it was: two
        // texts are never read through each other.
        if !reduceMotion {
            withAnimation(Motion.mode(reduceMotion)) { leaving = true }
            try? await Task.sleep(for: .milliseconds(200))
        }
        withAnimation(Motion.toggle(reduceMotion)) {
            forming = false
            leaving = false
            arrived = RunPhrase(key: key, text: text)
        }
    }

    /// Whether the row is still there a moment later; at once, `unless`.
    private func stays(unless now: Bool) async -> Bool {
        guard !now else { return true }
        try? await Task.sleep(for: .milliseconds(400))
        return !Task.isCancelled
    }

    /// The run as the model reads it: its results are read off the main
    /// actor. Nil for a row that left meanwhile.
    private func digest() async -> ToolDigest? {
        let (tools, after, record, scope) = (tools, after, record, scope)
        let digest = await Task.detached { ToolDigest(tools, after: after, record: record, scope: scope) }.value
        return Task.isCancelled ? nil : digest
    }
}

extension SessionModel {
    /// Names the server and the session in a run's phrase key: a fork
    /// copies its source's call ids, and two servers can hold the same.
    var phraseScope: String {
        "\(client.endpoint.baseURL.absoluteString)#\(id)"
    }
}

/// One tool call on one line; tap for its arguments and output.
struct ToolLine: View {
    let tool: ToolItem
    @State private var expanded: Bool
    /// The symbol's column grows with the text, so large type keeps it apart.
    @ScaledMetric(relativeTo: .footnote) private var glyph: CGFloat = 16
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(tool: ToolItem, expanded: Bool = false) {
        self.tool = tool
        _expanded = State(initialValue: expanded)
    }

    var body: some View {
        if tool.call.name == "plan", let plan = Checklist(tool.call.arguments) {
            PlanLine(plan: plan)
        } else if let agent = SubagentCall(tool) {
            SubagentLine(tool: tool, agent: agent)
        } else {
            plain
        }
    }

    private var plain: some View {
        let p = ToolPresentation(tool)
        return VStack(alignment: .leading, spacing: Space.item) {
            Button {
                withAnimation(Motion.toggle(reduceMotion)) { expanded.toggle() }
            } label: {
                HStack(spacing: Space.close) {
                    Image(systemName: p.symbol)
                        .font(.caption)
                        .frame(width: glyph)
                        .foregroundStyle(Theme.inkDim)
                    Text(p.verb)
                        .font(.footnote)
                        .foregroundStyle(.primary)
                        .layoutPriority(1)
                    if !p.subject.isEmpty {
                        Text(p.subject)
                            .font(.footnote.monospaced())
                            .foregroundStyle(Theme.inkDim)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    Spacer(minLength: 4)
                    ToolState(tool: tool, outcome: p.status)
                }
                .padding(.vertical, 5)
                .contentShape(.rect)
                .hitTarget()
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(p.verb) \(p.subject)")
            .accessibilityValue(tool.failed || tool.interrupted ? "Failed" : tool.isRunning ? "Running" : "")
            .accessibilityHint(expanded ? "Hides the tool details" : "Shows the tool details")
            if expanded {
                ToolDetails(tool: tool)
                    .padding(.leading, glyph + Space.close)
                    .transition(.opacity)
            }
        }
    }
}
