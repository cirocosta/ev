import EvKit
import SwiftUI

struct FeedRow: View {
    let item: FeedItem
    let model: SessionModel

    var body: some View {
        switch item.kind {
        case let .user(u):
            if u.input.from == "goal" {
                // the server's own words to the model, to keep it at the
                // goal: not a message anyone wrote, and not one to read.
                Label("Continued toward the goal", systemImage: "flag")
                    .font(.aside)
                    .foregroundStyle(Theme.inkDim)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityIdentifier("goal-continues")
            } else {
                UserBubble(item: u, discard: { Task { await model.discard(u.input) } })
            }
        case let .assistant(text):
            // whole: the feed itself shows an answer block by block, as
            // lines of its own (see `FeedLine`).
            MarkdownText(source: text)
                .textSelection(.enabled)
        case let .tool(t):
            ApprovalCard(tool: t, model: model)
        case let .question(q):
            QuestionRow(item: q)
        case let .turnEnd(summary):
            TurnEndRow(
                summary: summary,
                // once: a message on its way is the try already made.
                retry: model.canTryAgain(summary.end.id) ? { model.tryAgain(summary.end.id) } : nil
            )
        case let .notice(text):
            // a live room opening or closing is marked with its sign.
            Group {
                if text == Transcript.room.opened || text == Transcript.room.closed {
                    Label(text, systemImage: "waveform")
                } else {
                    Text(text)
                }
            }
            .font(.aside)
            .foregroundStyle(Theme.inkDim)
        case let .milestone(text):
            MilestoneRow(text: text)
        case let .spoken(line):
            SpokenRow(line: line)
        case let .thinking(thought):
            ThinkingRow(item: thought)
        }
    }
}

/// A line said in a live voice room. It sits where a written one would,
/// the person's on their side and the voice's on the other, and differs
/// only as speech does from writing: no filled bubble, and the small
/// waveform that is live voice's sign everywhere else.
struct SpokenRow: View {
    let line: SpokenItem

    var body: some View {
        HStack(spacing: 0) {
            if line.mine {
                Spacer(minLength: 48)
                words
                    .padding(.horizontal, 14)
                    .padding(.vertical, 9)
                    // where a written message is filled, a spoken one is
                    // only outlined.
                    .overlay {
                        RoundedRectangle(cornerRadius: Radius.bubble).strokeBorder(Theme.fillStrong, lineWidth: 1)
                    }
            } else {
                words
                Spacer(minLength: 0)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(line.mine ? "You said: \(line.text)" : "Voice said: \(line.text)")
        .contextMenu {
            Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = line.text }
        }
    }

    private var words: some View {
        HStack(alignment: .firstTextBaseline, spacing: Space.close) {
            mark
            Text(line.text)
                .foregroundStyle(Theme.ink)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var mark: some View {
        Image(systemName: "waveform")
            .font(.caption2.weight(.semibold))
            .foregroundStyle(line.mine ? AnyShapeStyle(Theme.inkDim) : AnyShapeStyle(.tint))
            .accessibilityHidden(true)
    }
}

struct UserBubble: View {
    let item: UserItem
    let discard: () -> Void
    @Environment(\.forkFrom) private var fork
    var body: some View {
        HStack {
            Spacer(minLength: 48)
            VStack(alignment: .trailing, spacing: 6) {
                if !item.input.from.isEmpty {
                    Label(fromLabel, systemImage: item.input.from == "voice" ? "waveform" : "arrow.turn.down.right")
                        .font(.caption2)
                        .foregroundStyle(Theme.inkDim)
                }
                MessageBubble(text: item.input.text, withdrawn: isDiscarded)
                    // any message a turn took is a place to branch from:
                    // the fork holds the conversation through it.
                    .contextMenu {
                        Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = item.input.text }
                        if let fork, let seq = item.messageSeq {
                            Button("Fork from Here", systemImage: "arrow.triangle.branch") { fork(seq) }
                        }
                    }
                if !item.input.attachments.isEmpty {
                    Label(
                        "\(item.input.attachments.count) image\(item.input.attachments.count == 1 ? "" : "s")",
                        systemImage: "photo"
                    )
                    .font(.caption2)
                    .foregroundStyle(Theme.inkDim)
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
            .foregroundStyle(Theme.inkDim)
        case let .discarded(reason):
            // the server's own words for a message its sender took back
            // read as a log line; anything else it says is kept.
            Text(reason.isEmpty || reason == "discarded by user" ? "Withdrawn" : reason.sentenceCased)
                .font(.caption2)
                .foregroundStyle(Theme.inkDim)
        case .delivered:
            EmptyView()
        }
    }
}

/// Text to read whole, in a sheet the session's page owns.
struct Reading: Identifiable {
    let id = UUID()
    let title: String
    let text: String
}

extension EnvironmentValues {
    /// Opens text whole in a sheet; nil where there is none to open.
    @Entry var readWhole: (@MainActor (Reading) -> Void)?
    /// Starts a new session from this one's conversation through the
    /// message recorded at a seq; nil where that cannot be done.
    @Entry var forkFrom: (@MainActor (UInt64) -> Void)?
    /// Opens another session, as one just forked from this one.
    @Entry var openSession: (@MainActor (SessionRef) -> Void)?
    /// The server of the session on screen, for links to its other
    /// sessions, such as a subagent's.
    @Entry var sessionServer: URL?
    /// Where the children scheduled in the run on screen run, by child:
    /// a wait names no machine, so only these can be linked.
    @Entry var subagentPlaces: [String: String] = [:]
}

/// The words of a message in their bubble, the same whether the message
/// is on its way or in the journal. A long one, such as a review handed
/// over from another session, is folded: it was written, not waited for,
/// and whole it is a row several screens tall. A lazy stack that meets
/// such a row at the end of a feed takes the feed for many times its
/// height, and the feed opened past its last row, on a blank page. So it
/// never unfolds in place: the whole of it opens in a sheet, which the
/// page owns and which stays open when the message's record arrives.
struct MessageBubble: View {
    let text: String
    /// Taken back by its sender.
    var withdrawn = false
    @Environment(\.readWhole) private var read

    /// The lines a folded message shows.
    nonisolated static let fold = 10

    nonisolated static func isLong(_ text: String) -> Bool {
        text.utf8.count > fold * 60 || text.utf8.count(where: { $0 == 0x0A }) >= fold
    }

    var body: some View {
        let long = Self.isLong(text)
        VStack(alignment: .trailing, spacing: 6) {
            Text(text)
                .lineLimit(long ? Self.fold : nil)
                // as tall as its words at any text size: never cut short
                // by the row it is in.
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
                .background(Theme.fillStrong, in: .rect(cornerRadius: Radius.bubble))
                .opacity(withdrawn ? 0.4 : 1)
                .strikethrough(withdrawn)
            if long, let read {
                ShowAllButton { read(Reading(title: "Message", text: text)) }
            }
        }
    }
}

/// A call that waits for a decision, which is never folded away.
struct ApprovalCard: View {
    let tool: ToolItem
    let model: SessionModel
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        // the decision itself lives in the bottom bar, always in reach;
        // here the call is a line of the record, marked by its raised
        // hand as the one that waits. what the model meant it for goes
        // above it, in its own words: the call and its state stay its own.
        VStack(alignment: .leading, spacing: Space.tight) {
            if let intent = tool.intent {
                Text(intent)
                    .font(.aside)
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(typeSize.isAccessibilitySize ? 3 : 1)
                    .accessibilityIdentifier("approval-intent")
            }
            ToolLine(tool: tool)
        }
    }
}

struct ToolState: View {
    let tool: ToolItem
    /// How the call went, as the row read it from the result.
    let outcome: ToolStatus

    var body: some View {
        Group {
            if tool.awaitsDecision {
                Image(systemName: "hand.raised.fill").foregroundStyle(Theme.waiting)
            } else if tool.isRunning {
                ProgressView().controlSize(.mini)
            } else if tool.approved == false || tool.failed || tool.interrupted {
                Image(systemName: "xmark").foregroundStyle(Theme.failed)
            } else if outcome.isBackground {
                Image(systemName: "play").foregroundStyle(Theme.inkDim)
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
    /// The output decoded from the result, and the result it is of.
    @State private var decoded: (of: String, output: String?)?
    /// The input as indented JSON, and the call it is of.
    @State private var encoded: (of: String, input: String)?

    var body: some View {
        // a result that is its own output is shown at once. one that is
        // json is decoded here, for the call that was opened, and not on
        // the main actor: a line of a run decodes nothing.
        let output = ToolOutcome.plainOutput(tool.result) ?? decoded.flatMap { $0.of == tool.result ? $0.output : nil }
        // so is the input: a shell command at once, as the command itself;
        // any other encoded off the main actor, once for the call. sorted
        // and indented, an edit's arguments are as long as the edit.
        let input = Self.command(of: tool.call) ?? encoded.flatMap { $0.of == tool.call.id ? $0.input : nil }
        VStack(alignment: .leading, spacing: 8) {
            if let effect = tool.approval?.effect, !effect.isEmpty {
                Text(effect).font(.caption).foregroundStyle(Theme.inkDim)
            }
            if let input {
                MonoBox(title: "Input", text: input)
            }
            if let output, !output.isEmpty {
                MonoBox(title: "Output", text: output)
            }
        }
        .padding(.leading, 24)
        .task(id: tool.result) {
            guard let result = tool.result, ToolOutcome.plainOutput(result) == nil else { return }
            decoded = await (result, Self.output(of: result))
        }
        .task(id: tool.call.id) {
            let call = tool.call
            guard call.arguments != .null, Self.command(of: call) == nil else { return }
            encoded = await (call.id, Self.input(of: call.arguments))
        }
    }

    @concurrent private nonisolated static func output(of result: String) async -> String? {
        ToolOutcome(result).output
    }

    @concurrent private nonisolated static func input(of arguments: JSONValue) async -> String {
        arguments.prettyText
    }

    /// A shell command, which reads better as the command itself than as
    /// its arguments: nil for any other call.
    nonisolated static func command(of call: ToolCall) -> String? {
        guard call.name == "shell", let command = call.arguments["command"]?.string else { return nil }
        return "$ " + command
    }
}

/// A tool's input or output: a few lines inline, the rest in a sheet,
/// so a long log does not stretch the feed or make it heavy to scroll.
struct MonoBox: View {
    let title: String
    let text: String
    @State private var showingAll = false

    nonisolated static let inlineLines = 8
    /// And as much text at most: a result of one-line JSON is one line of
    /// 64 KiB, which is neither a few lines nor light to draw.
    nonisolated static let inlineBytes = 2048

    /// The last lines of `text`, where a command says how it went; nil
    /// when it is short enough to show whole. It reads the text's end
    /// only: a body is evaluated often, and a log is long.
    nonisolated static func tail(of text: String) -> String? {
        Excerpt.tail(of: text, lines: inlineLines, bytes: inlineBytes)
    }

    var body: some View {
        let tail = Self.tail(of: text)
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(title.uppercased())
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(Theme.faint)
                Spacer()
                if tail != nil {
                    ShowAllButton { showingAll = true }
                }
            }
            ScrollView(.horizontal, showsIndicators: false) {
                Text(tail ?? text)
                    .font(.system(.caption, design: .monospaced))
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.fill, in: .rect(cornerRadius: Radius.card))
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
                    // read, not edited: it closes as the other reading
                    // sheets do.
                    Button(role: .close) { dismiss() }
                }
                ToolbarItem(placement: .primaryAction) {
                    CopyToolbarButton { text }
                }
            }
        }
        .presentationDetents([.medium, .large])
        .presentationBackgroundInteraction(.enabled(upThrough: .medium))
    }
}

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
    @Environment(\.dynamicTypeSize) private var type

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label("Wants to use \(approval.tool)", systemImage: "hand.raised.fill")
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(Theme.waiting)
            if !approval.effect.isEmpty {
                // a sentence, so set as prose; what it quotes in backticks
                // still reads as code.
                Text(inlineMarkdown(approval.effect))
                    .font(.callout)
                    .lineLimit(5)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Group {
                // side by side the labels truncate at accessibility sizes;
                // stacked, the answer most often given comes first.
                if type.isAccessibilitySize {
                    VStack(spacing: 10) { approve; deny }
                } else {
                    HStack(spacing: 10) { deny; approve }
                }
            }
            .buttonBorderShape(.capsule)
            .controlSize(.large)
            // an approval replayed from history may already be decided
            // further on; act only on the one that waits now.
            .disabled(working || !live)
        }
        .padding(14)
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
        .sensoryFeedback(.impact(weight: .medium), trigger: denied)
    }

    private var deny: some View {
        Button(role: .destructive) {
            decide(false)
        } label: {
            Label("Deny", systemImage: "xmark")
                .frame(maxWidth: .infinity)
        }
        // filled, not glass: glass stays on the card around them.
        .buttonStyle(.bordered)
    }

    private var approve: some View {
        Button {
            decide(true)
        } label: {
            Label("Approve", systemImage: "checkmark")
                .foregroundStyle(Theme.onAccent)
                .frame(maxWidth: .infinity)
        }
        .buttonStyle(.borderedProminent)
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
