import EvKit
import ImageIO
import PhotosUI
import SwiftUI

struct SessionView: View {
    @State private var model: SessionModel
    @State private var draft = ""
    @State private var attachments: [Attachment] = []
    @State private var answering: Question?
    /// An answer on its way to another session.
    @State private var forwarded: Forwarded?
    /// A long message opened whole.
    @State private var reading: Reading?
    @State private var atBottom = true
    /// The message sent from this page that is held near the top of the
    /// screen while its reply grows into the room below (see `floor`), by
    /// its input id. Tied to that send, not to whichever message is newest.
    @State private var anchor: String?
    /// Where the newest message sits in the feed, from its top.
    @State private var anchorY: CGFloat?
    /// The next measure of the newest message is of one just sent: the
    /// feed glides to it.
    @State private var justSent = false
    /// The height of the feed that shows between the bars.
    @State private var visible: CGFloat = 0
    /// A conversation by voice with this session, when one is on.
    @State private var live = LiveVoice()
    @State private var position = ScrollPosition(edge: .bottom)
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(client: EvClient, id: String, initial: SessionInfo?, first: String? = nil) {
        let model = SessionModel(client: client, id: id, info: initial, first: first)
        _model = State(initialValue: model)
        // a session started by saying what to do opens on that message.
        _anchor = State(initialValue: model.sent?.id)
    }

    var body: some View {
        // the feed appears once the replay is in, so its scroll view starts
        // at the end of the whole history instead of chasing a growing one.
        Group {
            if model.replayed || model.isNew {
                feed
            } else {
                ProgressView()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .background(Theme.background)
        // what changes often lives in children, which observe it alone; a
        // streamed token or a status frame never re-runs this body.
        .safeAreaBar(edge: .bottom, spacing: 0) {
            SessionBar(model: model, live: live, draft: $draft, attachments: $attachments, answering: $answering)
        }
        .navigationTitle(model.title)
        .navigationBarTitleDisplayMode(.inline)
        .modifier(ConnectionSubtitle(model: model))
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                SessionMenu(model: model, live: live) {
                    live.start(with: VoiceSession(
                        // while a turn runs, what is said steers it.
                        send: { model.send($0, mode: model.state.isRunning ? .steer : .queue) },
                        reply: { model.reply(to: $0) },
                        failed: { model.failed($0) },
                        // after what is typed, never in its place.
                        keep: { draft = draft.isEmpty ? $0 : draft + "\n" + $0 },
                        report: { model.error = $0 }
                    ))
                }
            }
        }
        .sheet(item: $answering) { q in
            QuestionSheet(question: q, model: model)
        }
        .sheet(item: $forwarded) { ForwardSheet(forwarded: $0) }
        .environment(\.forwardAnswer) { forwarded = $0 }
        .sheet(item: $reading) { ReadingSheet(reading: $0) }
        .environment(\.readWhole) { reading = $0 }
        .background { Announcer(model: model, live: live) }
        .task { await model.follow() }
        .onDisappear { live.end() }
    }

    /// How the feed moves when something arrives at its end.
    private var arrival: Animation? {
        model.caughtUp && !reduceMotion ? .smooth(duration: 0.22) : nil
    }

    /// How much of what came before a sent message still shows above it.
    private static let peek: CGFloat = 40

    /// The least height of the feed's content while a sent message is held
    /// near the top: enough that, with the feed at its end, the message
    /// sits a peek below the top edge. The reply then fills the room under
    /// it without moving anything, and only once it is taller than the
    /// screen does the feed follow its end again. "Never move the reader
    /// against their intent."
    private var floor: CGFloat {
        // not for a send that failed: its bubble left the feed, and room
        // kept for it would be a screen of nothing.
        guard let target, !model.failed(target), let anchorY, visible > 0 else { return 0 }
        return anchorY + visible - Self.peek
    }

    /// The held message as it is known now: a steer whose turn ended is
    /// sent again under a new id, and stays the same message.
    private var target: String? {
        anchor.map(model.latest)
    }

    /// Notes where a message sits, if it is the one held.
    private func mark(_ newest: Bool) -> AnchorMark {
        AnchorMark(newest: newest) { y in
            guard anchorY != y else { return }
            // the first time after a send, the feed glides the message up;
            // later corrections, as rows above are measured, are not acted
            // out.
            let glides = justSent && !reduceMotion
            justSent = false
            withAnimation(glides ? .smooth(duration: 0.35) : nil) { anchorY = y }
        }
    }

    private var feed: some View {
        // the held message, on its way or as its row in the journal.
        let pending = target
        let recorded = target.map { "input-\($0)" }
        return ScrollView {
            // no spacing of the stack's own: each line carries the space
            // above it (see `Space`).
            LazyVStack(alignment: .leading, spacing: 0) {
                if FrameMeter.control {
                    // a measurement's control: plain rows, the same scroll.
                    ForEach(0 ..< 400, id: \.self) { n in
                        Text("Row \(n): plain text, as tall as a line or two of an answer.")
                    }
                } else {
                    ForEach(model.lines) { line in
                        if Space.kind(of: line) == .message {
                            FeedLineRow(line: line, model: model).modifier(mark(line.id == recorded))
                        } else {
                            FeedLineRow(line: line, model: model)
                        }
                    }
                }
                // sent, not yet in the journal: shown as said, so a message
                // never waits on a round trip to appear. its journal record
                // takes its place in the same update.
                ForEach(model.outgoing.filter { $0.failure == nil }) { item in
                    // where its row in the journal will sit: a passage
                    // under what is there, nothing above the very first.
                    let first = model.lines.isEmpty && item.id == model.outgoing.first { $0.failure == nil }?.id
                    PendingBubble(text: item.text)
                        .padding(.top, first ? 0 : Space.passage)
                        .modifier(mark(item.id == pending))
                }
                LiveTail(model: model)
            }
            .coordinateSpace(.named(AnchorMark.space))
            .frame(minHeight: floor, alignment: .top)
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
            // a new row fades in where it lands.
            .animation(arrival, value: model.lines.count)
        }
        .scrollPosition($position)
        .defaultScrollAnchor(.bottom)
        .defaultScrollAnchor(.bottom, for: .sizeChanges)
        // both edges: without it at the bottom, text scrolled under the
        // composer showed through the field, one line over the other.
        .scrollEdgeEffectStyle(.soft, for: .all)
        // the container's height is already what shows between the bars.
        .onScrollGeometryChange(for: CGFloat.self) { $0.containerSize.height } action: { _, height in
            visible = height
        }
        .onChange(of: model.sent) { _, sent in
            // a message sent, or sent again, from here: hold it near the
            // top from now on, measured anew, and come to the end if the
            // feed was elsewhere.
            guard let sent else { return }
            anchor = sent.id
            justSent = true
            position.scrollTo(edge: .bottom)
        }
        .onScrollGeometryChange(for: Bool.self) { g in
            // within a short reach of the end counts as following along.
            g.visibleRect.maxY >= g.contentSize.height - 60
        } action: { _, near in
            atBottom = near
        }
        .scrollDismissesKeyboard(.interactively)
        .modifier(MeasuredScroll(position: $position))
        .task {
            // a measurement run: count frames from the first streamed token.
            if FrameMeter.idles {
                // the control: what this machine counts with nothing to do.
                guard await MeasuredScroll.pause(3) else { return }
                await FrameMeter.shared.measure("idle") {
                    _ = await MeasuredScroll.pause(10)
                }
            }
            guard FrameMeter.watchesStream else { return }
            // false when the task is cancelled: leaving the screen ends
            // the measurement instead of spinning on a sleep that throws.
            let untilText = { (present: Bool) async -> Bool in
                while model.streamedText.isEmpty == present {
                    guard await MeasuredScroll.pause(0.02) else { return false }
                }
                return true
            }
            if FrameMeter.skipsFirstStream {
                guard await untilText(true), await untilText(false) else { return }
            }
            guard await untilText(true) else { return }
            await FrameMeter.shared.measure("stream") {
                _ = await MeasuredScroll.pause(10)
            }
        }
        // following the end is the bottom anchor's job alone: a scroll on
        // each token would fight a finger and cancel animated scrolls.
        .overlay(alignment: .bottomTrailing) {
            ScrollToEnd(hidden: atBottom || !model.replayed) {
                // a long feed sliding past is the motion to spare.
                withAnimation(reduceMotion ? nil : .smooth) { position.scrollTo(edge: .bottom) }
            }
        }
    }
}

/// The bar under the feed: what waits on you, failed sends, the composer.
private struct SessionBar: View {
    let model: SessionModel
    let live: LiveVoice
    @Binding var draft: String
    @Binding var attachments: [Attachment]
    @Binding var answering: Question?
    /// Approvals the server took: the success haptic plays here, since
    /// the card that asked leaves as its answer arrives.
    @State private var approvals = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(spacing: 8) {
            if live.isOn {
                LiveVoiceBar(live: live)
                    .transition(.rise(reduced: reduceMotion))
            }
            if model.caughtUp, let approval = model.state.pendingApproval {
                ApprovalPrompt(approval: approval, model: model) { approvals += 1 }
                    .transition(.rise(reduced: reduceMotion))
            }
            if model.caughtUp, let q = model.state.pendingQuestion {
                AttentionBanner(
                    text: q.questions.first?.question ?? "The model has a question",
                    symbol: "questionmark.bubble.fill"
                ) {
                    answering = q
                }
                .transition(.rise(reduced: reduceMotion))
            }
            if let error = model.error {
                Label(error, systemImage: "exclamationmark.triangle.fill")
                    .font(.caption)
                    .foregroundStyle(Theme.failed)
                    .padding(.horizontal, 12)
                    .onTapGesture { model.error = nil }
            }
            ForEach(model.outgoing.filter { $0.failure != nil }) { item in
                UnsentRow(
                    item: item,
                    canEdit: draft.isEmpty && attachments.isEmpty,
                    retry: { model.retry(item) },
                    edit: {
                        // whole, into an empty draft: its images with its words.
                        if let taken = model.takeBack(item) {
                            draft = taken.text
                            attachments = taken.attachments
                        }
                    }
                )
                .transition(.rise(reduced: reduceMotion))
            }
            Composer(model: model, draft: $draft, attachments: $attachments)
        }
        .padding(.horizontal, 12)
        .padding(.bottom, 8)
        .sensoryFeedback(.success, trigger: approvals)
        .animation(.smooth, value: model.state.pendingQuestion?.id)
        .animation(.smooth, value: model.state.pendingApproval?.id)
        .animation(.smooth, value: live.isOn)
    }
}

/// Haptics and VoiceOver for what a sighted person would glance at.
private struct Announcer: View {
    let model: SessionModel
    let live: LiveVoice

    var body: some View {
        Color.clear
            // a send that failed frees a room that waits on it.
            .onChange(of: model.outgoing) {
                if live.isOn {
                    live.sessionChanged()
                }
            }
            // an input withdrawn elsewhere ends no turn, and a room that
            // waits on its answer would wait for good.
            .onChange(of: model.state.discards) {
                if live.isOn {
                    live.sessionChanged()
                }
            }
            .sensoryFeedback(.warning, trigger: model.attentionTick)
            .onChange(of: model.attentionTick) {
                AccessibilityNotification.Announcement(
                    model.state.pendingQuestion != nil ? "The session has a question" : "The session waits for approval"
                ).post()
            }
            .onChange(of: model.state.endedTurns) { old, new in
                guard model.caughtUp, new > old else { return }
                AccessibilityNotification.Announcement("Turn finished").post()
                // only the reply to what a voice conversation sent is
                // spoken; with none on, nothing is looked up.
                if live.isOn {
                    live.sessionChanged()
                }
            }
    }
}

/// Reports where a message sits in the feed, when it is the newest one.
/// On every message row, so that a row keeps its identity whether or not
/// it is the newest.
struct AnchorMark: ViewModifier {
    static let space = "feed"
    let newest: Bool
    let at: (CGFloat) -> Void

    func body(content: Content) -> some View {
        content.onGeometryChange(for: CGFloat.self) { $0.frame(in: .named(Self.space)).minY } action: { y in
            if newest {
                at(y)
            }
        }
    }
}

extension Question: @retroactive Identifiable {}

/// Returns to the end of the feed. It is always in the hierarchy and only
/// fades: inserting a glass button builds its effect on the spot, which
/// dropped frames the first time a feed was scrolled away from its end.
private struct ScrollToEnd: View {
    let hidden: Bool
    let action: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button("Scroll to the end", systemImage: "arrow.down", action: action)
            .labelStyle(.iconOnly)
            .font(.body.weight(.semibold))
            .buttonStyle(.glass)
            .buttonBorderShape(.circle)
            .controlSize(.large)
            .padding(16)
            .opacity(hidden ? 0 : 1)
            .scaleEffect(hidden && !reduceMotion ? 0.6 : 1)
            .allowsHitTesting(!hidden)
            .accessibilityHidden(hidden)
            .animation(.smooth, value: hidden)
    }
}

/// How the session's controls arrive: with travel, or as a plain fade
/// for someone who asked the system to reduce motion.
extension AnyTransition {
    /// A row of the bar rising into place.
    static func rise(reduced: Bool) -> AnyTransition {
        reduced ? .opacity : .move(edge: .bottom).combined(with: .opacity)
    }

    /// A round control growing into place.
    static func grow(reduced: Bool) -> AnyTransition {
        reduced ? .opacity : .scale.combined(with: .opacity)
    }
}

/// A message on its way, drawn as the bubble it is about to become.
struct PendingBubble: View {
    let text: String

    var body: some View {
        HStack {
            Spacer(minLength: 48)
            // the same bubble as the journal's row, folded alike: a long
            // message does not change height when its record arrives.
            MessageBubble(text: text)
        }
    }
}

/// What the turn is doing now: the text streaming in, or the activity.
struct LiveTail: View {
    let model: SessionModel

    var body: some View {
        let t = model.state
        // spaced as the row that takes its place will be, so nothing moves
        // when a streamed answer becomes its rows.
        // a message on its way is what the tail follows, when there is one.
        let before = model.outgoing.contains { $0.failure == nil } ? .message : model.lines.last.map(Space.kind(of:))
        if !model.streamedText.isEmpty {
            MarkdownText(source: model.streamedText, streaming: true)
                .padding(.top, Space.between(before, .prose))
                .transition(.opacity)
            // also while a tool runs: taking the line away for the length of a
            // command and bringing it back moved the whole feed down and up.
        } else if t.isRunning, t.pendingApproval == nil, t.pendingQuestion == nil {
            let activity = t.activity.isEmpty ? "Working" : t.activity.sentenceCased
            HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                // the dot a running session has in the list, so "at work"
                // looks the same in both places.
                StatusGlyph(status: "running")
                // on one line where both fit; at large text sizes the time
                // goes under the activity instead of squeezing it.
                ViewThatFits(in: .horizontal) {
                    HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                        activityText(activity)
                        elapsed(since: t.startedAt)
                    }
                    VStack(alignment: .leading, spacing: Space.hair) {
                        activityText(activity)
                        elapsed(since: t.startedAt)
                    }
                }
            }
            .font(.subheadline)
            .accessibilityElement(children: .combine)
            // room of its own: pressed against the composer it read as a
            // caption of the field, not as what the session is doing.
            .padding(.top, Space.between(before, .aside))
            .padding(.bottom, Space.passage)
            .transition(.opacity)
        }
    }
}

private extension LiveTail {
    /// What the session does, in shimmering text. The shimmer dims and
    /// lifts full-strength text, so it starts from primary and rests near
    /// secondary.
    func activityText(_ activity: String) -> some View {
        Text(activity)
            .foregroundStyle(.primary)
            .shimmering()
    }

    /// How long the turn has run. Only this redraws each second, and it
    /// stays still: quieter than what the session does.
    @ViewBuilder
    func elapsed(since started: Date?) -> some View {
        if let started {
            TimelineView(.periodic(from: .now, by: 1)) { context in
                Text(TurnEndRow.duration(context.date.timeIntervalSince(started)))
                    .monospacedDigit()
                    .foregroundStyle(.tertiary)
            }
        }
    }
}

/// The bar's subtitle: where the session runs and on what model, or how
/// its connection fares. a modifier, so a status frame re-runs this body
/// alone and not the session view's.
private struct ConnectionSubtitle: ViewModifier {
    let model: SessionModel

    func body(content: Content) -> some View {
        content
            .navigationSubtitle(subtitle)
            .background(alignment: .top) {
                // the session's state for UI tests and VoiceOver: what it
                // does now and how many turns ended, which lazy feed rows
                // cannot tell. the bar draws the subtitle, so this is clear.
                Color.clear
                    .frame(width: 1, height: 1)
                    .accessibilityElement()
                    .accessibilityLabel("Session state")
                    .accessibilityIdentifier("session-state")
                    .accessibilityValue("\(state) \(model.state.endedTurns)")
            }
    }

    private var subtitle: String {
        switch model.connection {
        case .live: detail
        case .connecting: "Connecting"
        case .reconnecting: "Reconnecting"
        case let .failed(message): message
        }
    }

    private var state: String {
        let t = model.state
        if t.pendingApproval != nil {
            return "approval"
        }
        if t.pendingQuestion != nil {
            return "question"
        }
        return t.isRunning ? "running" : "idle"
    }

    private var detail: String {
        guard let info = model.info else { return "" }
        return [info.place, info.model].filter { !$0.isEmpty }.joined(separator: " · ")
    }
}

struct AttentionBanner: View {
    let text: String
    let symbol: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                Image(systemName: symbol)
                    .foregroundStyle(Theme.waiting)
                    // once on arrival; color and place carry it after.
                    .symbolEffect(.bounce, value: text)
                Text(inlineMarkdown(text))
                    .font(.subheadline.weight(.medium))
                    .lineLimit(2)
                    .multilineTextAlignment(.leading)
                Spacer()
                Text("Answer").font(.subheadline.weight(.semibold))
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 12)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.tint(Theme.waitingGlass).interactive(), in: .rect(cornerRadius: Radius.panel))
    }
}

struct SessionMenu: View {
    let model: SessionModel
    let live: LiveVoice
    let startLive: () -> Void

    var body: some View {
        Menu {
            if let info = model.info {
                Section {
                    Label(info.cwd, systemImage: "folder")
                    Label(
                        [info.provider, info.model, info.effort].filter { !$0.isEmpty }.joined(separator: " · "),
                        systemImage: "cpu"
                    )
                    Label(
                        info.permissions.isEmpty ? "permissions unknown" : info.permissions,
                        systemImage: "lock.shield"
                    )
                    if !info.controller.isEmpty {
                        Label("Controlled by \(info.controller)", systemImage: "hand.point.up.left")
                    }
                }
            }
            if live.isOn {
                Button("End Live Voice", systemImage: "waveform.slash") { live.end() }
            } else {
                Button("Live Voice", systemImage: "waveform", action: startLive)
            }
            Button("Copy Session ID", systemImage: "doc.on.doc") {
                UIPasteboard.general.string = model.id
            }
            if model.state.isRunning {
                Button("Interrupt Turn", systemImage: "stop.circle", role: .destructive) {
                    Task { await model.interrupt() }
                }
            }
        } label: {
            Image(systemName: "ellipsis")
        }
    }
}
