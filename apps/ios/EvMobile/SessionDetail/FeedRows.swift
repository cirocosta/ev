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
                UserBubble(
                    item: u, client: model.client, session: model.id,
                    discard: { Task { await model.discard(u.input) } }
                )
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
        case let .asyncQuestion(card):
            AsyncQuestionCard(item: card, model: model)
        case let .turnEnd(summary):
            TurnEndRow(
                summary: summary,
                // once: a message on its way is the try already made.
                retry: model.canTryAgain(summary.end.id) ? { model.tryAgain(summary.end.id) } : nil
            )
        case let .notice(text):
            if Transcript.marksRoom(text) {
                RoomMark(text: text)
            } else {
                Text(text)
                    .font(.aside)
                    .foregroundStyle(Theme.inkDim)
            }
        case let .milestone(text):
            MilestoneRow(text: text)
        case let .spoken(line):
            SpokenRow(line: line)
        case let .thinking(thought):
            ThinkingRow(item: thought)
        }
    }
}

/// Where a live voice room opens or closes: its sign and its words, set
/// into a line across the thread.
struct RoomMark: View {
    let text: String

    var body: some View {
        HStack(spacing: Space.close) {
            rule.frame(width: 16)
            Label(text, systemImage: "waveform")
                .font(.aside)
                .foregroundStyle(Theme.inkDim)
                .layoutPriority(1)
            rule
        }
        .accessibilityElement(children: .combine)
    }

    private var rule: some View {
        Theme.border.frame(height: 1).accessibilityHidden(true)
    }
}

/// The waveform before words that were spoken.
private struct SpokenMark: View {
    let style: AnyShapeStyle

    var body: some View {
        Image(systemName: "waveform")
            .font(.caption2.weight(.semibold))
            .foregroundStyle(style)
            .accessibilityHidden(true)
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
            SpokenMark(style: line.mine ? AnyShapeStyle(Theme.inkDim) : AnyShapeStyle(.tint))
            Text(line.text)
                .foregroundStyle(Theme.ink)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

struct UserBubble: View {
    let item: UserItem
    /// Where the images sent with it are read from.
    let client: EvClient
    let session: String
    let discard: () -> Void
    @Environment(\.forkFrom) private var fork
    @Environment(\.readWhole) private var read

    var body: some View {
        if item.input.from == "schedule" {
            VStack(alignment: .leading, spacing: Space.tight) {
                Button {
                    read?(Reading(title: "Scheduled run", text: item.input.text))
                } label: {
                    VStack(alignment: .leading, spacing: Space.hair) {
                        Label("Scheduled run", systemImage: "clock")
                            .font(.meta.weight(.semibold))
                        Text(item.input.text)
                            .font(.subheadline)
                            .lineLimit(2)
                    }
                    .multilineTextAlignment(.leading)
                    .foregroundStyle(Theme.inkDim)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .hitTarget()
                    .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Scheduled run: \(item.input.text)")
                .accessibilityHint("Opens the full instruction")
                .accessibilityIdentifier("scheduled-run")
                .contextMenu { menu }
                stateLabel
            }
        } else {
            bubble
        }
    }

    /// Said in a live room, which handed it to the main thread.
    private var spoken: Bool {
        item.input.from == "voice"
    }

    private var bubble: some View {
        HStack {
            Spacer(minLength: 48)
            VStack(alignment: .trailing, spacing: 6) {
                if !item.input.from.isEmpty, !spoken {
                    Label(Self.fromLabel(item.input.from), systemImage: "arrow.turn.down.right")
                        .font(.caption2)
                        .foregroundStyle(Theme.inkDim)
                }
                // an image sent alone has no words to put in a bubble.
                if !item.input.text.isEmpty || item.input.attachments.isEmpty {
                    MessageBubble(text: item.input.text, withdrawn: isDiscarded, spoken: spoken)
                        .contextMenu { menu }
                }
                if !item.input.attachments.isEmpty {
                    SentPhotos(client: client, session: session, attachments: item.input.attachments)
                        .opacity(isDiscarded ? 0.4 : 1)
                        .contextMenu {
                            if item.input.text.isEmpty {
                                menu
                            }
                        }
                }
                stateLabel
            }
        }
    }

    /// Any message a turn took is a place to branch from: the fork holds
    /// the conversation through it.
    @ViewBuilder private var menu: some View {
        if !item.input.text.isEmpty {
            Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = item.input.text }
        }
        if let fork, let seq = item.messageSeq {
            Button("Fork from Here", systemImage: "arrow.triangle.branch") { fork(seq) }
        }
    }

    private var isDiscarded: Bool {
        if case .discarded = item.state {
            return true
        }
        return false
    }

    nonisolated static func fromLabel(_ origin: String) -> String {
        switch origin {
        case "parent": "From the parent session"
        case "goal": "Goal"
        case "plan": "Plan"
        case "notification": "Notification"
        case _ where origin.wholeMatch(of: #/delegated\/[0-9a-f]{32}\/[0-9a-f]{32}/#) != nil: "From the assistant"
        default: origin.capitalized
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
    /// Said rather than written: the waveform tells the two apart.
    var spoken = false
    @Environment(\.readWhole) private var read

    /// The lines a folded message shows.
    nonisolated static let fold = 10

    nonisolated static func isLong(_ text: String) -> Bool {
        text.utf8.count > fold * 60 || text.utf8.count(where: { $0 == 0x0A }) >= fold
    }

    var body: some View {
        let long = Self.isLong(text)
        VStack(alignment: .trailing, spacing: 6) {
            HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                if spoken {
                    SpokenMark(style: AnyShapeStyle(Theme.inkDim))
                }
                Text(text)
                    .lineLimit(long ? Self.fold : nil)
                    // as tall as its words at any text size: never cut short
                    // by the row it is in.
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityLabel(spoken ? "You said, sent to the main thread: \(text)" : text)
            }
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

/// All of a long output, scrollable both ways, selectable, and copyable.
struct FullText: View {
    let title: String
    let text: String
    @Environment(\.dismiss) private var dismiss
    /// The reading size, kept between sheets; a pinch changes it.
    @AppStorage("output.fontSize") private var size = FullText.standardSize
    @ScaledMetric(relativeTo: .footnote) private var scaledStandardSize = FullText.standardSize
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
                            .font(.system(size: scaledStandardSize * (size / Self.standardSize), design: .monospaced))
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
    @Environment(\.readWhole) private var read

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label("Wants to use \(approval.tool)", systemImage: "hand.raised.fill")
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(Theme.waiting)
            if !approval.effect.isEmpty {
                Button {
                    read?(Reading(title: "Approval Details", text: approval.effect))
                } label: {
                    HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                        Text(inlineMarkdown(approval.effect))
                            .font(.callout)
                            .lineLimit(type.isAccessibilitySize ? 2 : 3)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Image(systemName: "chevron.right")
                            .font(.footnote.weight(.semibold))
                            .foregroundStyle(Theme.inkDim)
                    }
                    .frame(minHeight: 44)
                    .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityHint("Opens the full approval details")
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
