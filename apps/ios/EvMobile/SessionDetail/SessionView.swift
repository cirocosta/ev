import EvKit
import SwiftUI

struct SessionView: View {
    @State private var model: SessionModel
    @State private var schedules: AssistantSchedules
    @State private var draft = ""
    @State private var intent = Composer.DraftIntent()
    @State private var attachments: [Attachment] = []
    @State private var uploads = 0
    @State private var answering: Question?
    /// An answer on its way to another session.
    @State private var forwarded: Forwarded?
    /// A long message opened whole.
    @State private var reading: Reading?
    /// The session the assistant's conversation went on in, once this one
    /// closed.
    @State private var next: SessionInfo?
    /// Back from a newer chapter must return here, even if its receipt
    /// arrived while the other page was open.
    @State private var keepsChapter = false
    @Environment(\.nextChapter) private var chapters
    @Environment(\.openSession) private var openSession
    @Environment(\.openGitHub) private var openGitHub
    private let sessions: SessionsModel
    @State private var forked = 0
    @State private var forks = Forks()
    @State private var atBottom = true
    /// The message sent from this page that is held near the top of the
    /// screen while its reply grows into the room below (see `floor`), by
    /// its input id. Tied to that send, not to whichever message is newest.
    @State private var anchor: String?
    /// Which send of `anchor` holds now, and the hold a drag in progress
    /// began on: only that drag's end releases it.
    @State private var holdGeneration = 0
    @State private var grabbedHold: HeldPlace.Ticket?
    /// Where the held message sits in the feed, from its top, and which
    /// message that was measured for: a place measured for one message is
    /// never used for another.
    @State private var anchorAt: (id: String, y: CGFloat)?
    /// The next measure of the newest message is of one just sent: the
    /// feed glides to it.
    @State private var justSent = false
    /// The height of the feed that shows between the bars.
    @State private var visible: CGFloat = 0
    @State private var copyingRecovered = false
    @State private var seededCapability = false
    /// A conversation by voice with this session, when one is on.
    @State private var live = LiveVoice()
    /// The session was started to talk to: its room starts as the page
    /// arrives, once.
    @State private var entersLive: Bool
    @State private var position = ScrollPosition(edge: .bottom)
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// `live` is a session made a moment ago by asking for live voice: it
    /// has no first message, and its room starts with the page.
    init(
        sessions: SessionsModel, client: EvClient, id: String, initial: SessionInfo?, first: String? = nil,
        firstID: String? = nil,
        firstAttachments: [Attachment] = [], planning: Bool = false, live: Bool = false, recovers: Bool = false,
        firstIncarnation: String? = nil, firstPlanningReceipt: SessionModel.PlanningReceipt? = nil,
        draft: String = ""
    ) {
        _draft = State(initialValue: draft)
        self.sessions = sessions
        let model = SessionModel(
            client: client, id: id, info: initial, first: first, firstID: firstID,
            firstAttachments: firstAttachments, planning: planning, fresh: live, recovers: recovers,
            firstIncarnation: firstIncarnation, firstPlanningReceipt: firstPlanningReceipt,
            pairingAvailable: { [weak sessions] in
                sessions?.client(for: client.endpoint.baseURL) === client
            }
        )
        _model = State(initialValue: model)
        _schedules = State(initialValue: AssistantSchedules(client: client))
        _entersLive = State(initialValue: live)
        // a session started by saying what to do opens on that message.
        _anchor = State(initialValue: model.sent?.id)
    }

    private var supportsSessionInputs: Bool? {
        sessions.machines.first { $0.client === model.client }?.info?
            .supportsSessionInputs
    }

    /// Nothing but text waits to be sent.
    private var onlyText: Bool {
        attachments.isEmpty && uploads == 0 && answering == nil && !live.isOn
    }

    var body: some View {
        _ = HangWatch.note(
            "body anchor=\(anchor ?? "-") at=\(anchorAt.map { "\($0.y)" } ?? "-") visible=\(visible) "
                + "floor=\(floor) atBottom=\(atBottom) lines=\(model.lines.count) out=\(model.outgoing.count)"
        )
        // the feed appears once the replay is in, so its scroll view starts
        // at the end of the whole history instead of chasing a growing one.
        return Group {
            if model.replayed || model.isNew {
                feed
            } else if case let .failed(reason) = model.connection {
                // a stream that ended for good has nothing more to wait for.
                ContentUnavailableView(
                    "Can't Open This Session", systemImage: "exclamationmark.triangle",
                    description: Text(reason.summary)
                )
                .errorDetail(reason)
            } else {
                ProgressView()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .background { Theme.background.ignoresSafeArea() }
        // what changes often lives in children, which observe it alone; a
        // streamed token or a status frame never re-runs this body.
        .safeAreaBar(edge: .bottom, spacing: 0) {
            VStack(spacing: Space.tight) {
                if let input = model.recovered {
                    let needsCopy = model.needsNewDraft(input)
                    RecoveredFirst(
                        input: input, discarded: model.recoveredDiscarded, needsIdentity: needsCopy,
                        canEdit: Composer
                            .canTakeBack(draft: draft, attached: attachments.count, pending: uploads) &&
                            !copyingRecovered,
                        source: (
                            model.client,
                            model.id
                        )
                    ) {
                        if model.recoveredDiscarded || needsCopy {
                            let generation = model.inputLifeGeneration
                            copyingRecovered = true
                            Task {
                                defer { copyingRecovered = false }
                                guard generation == model.inputLifeGeneration,
                                      let copy = await model.copyRecoveredToDraft(input),
                                      generation == model.inputLifeGeneration,
                                      Composer.canTakeBack(draft: draft, attached: attachments.count, pending: uploads)
                                else { return }
                                draft = copy.0
                                attachments = copy.1
                            }
                        } else {
                            model.sendRecovered()
                        }
                    } discard: {
                        Task { await model.discardRecovered() }
                    }
                }
                ChapterBar(
                    model: model, draft: $draft, free: onlyText && intent.isPlainText, next: next,
                    keepsChapter: $keepsChapter
                ) { showsComposer in
                    SessionBar(
                        model: model, live: live, draft: $draft, attachments: $attachments,
                        answering: $answering,
                        uploads: $uploads,
                        intent: $intent,
                        showsComposer: showsComposer,
                        startLive: startLive
                    )
                }
            }
            // the composer under the column it writes into.
            .readingWidth()
        }
        .navigationTitle(model.title)
        .navigationBarTitleDisplayMode(.inline)
        .modifier(SessionHeader(model: model, schedules: schedules))
        .task(id: model.info?.assistant != nil) {
            guard model.info?.assistant != nil else { return }
            await schedules.refresh()
        }
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                WaitingCards(model: model) { id in
                    withAnimation(reduceMotion ? nil : .smooth) { position.scrollTo(id: id, anchor: .top) }
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                LandmarksMenu(model: model) { id in
                    withAnimation(reduceMotion ? nil : .smooth) { position.scrollTo(id: id, anchor: .top) }
                }
            }
        }
        .sheet(item: Bindable(model.asks).replying) { post in
            AsyncReplySheet(post: post, model: model)
        }
        .sheet(item: $answering) { q in
            QuestionSheet(question: q, model: model)
        }
        .modifier(AskedOpen(model: model, answering: $answering))
        .modifier(GoalDetailsSheet(model: model))
        .modifier(FollowsChapters(
            model: model, draft: $draft,
            free: onlyText && reading == nil && forwarded == nil && model.asks.replying == nil,
            next: $next, intent: intent, keepsChapter: keepsChapter
        ))
        .onChange(of: chapters?.openingSuccessor, initial: true) { _, current in
            guard let current, current.id != model.id else { return }
            if draft.isEmpty, onlyText, intent.isPlainText,
               model.sent == nil, model.outgoing.isEmpty, !model.state.isRunning,
               reading == nil, forwarded == nil, model.asks.replying == nil
            {
                chapters?.go(current, "")
            } else {
                // keep what was typed here; if this chapter has closed,
                // Continue can still take plain text along explicitly.
                keepsChapter = true
                next = current
            }
        }
        .sheet(item: $forwarded) { ForwardSheet(forwarded: $0) }
        .environment(\.forwardAnswer) { forwarded = $0 }
        .environment(\.forkFrom) { [generation = model.inputLifeGeneration] seq in
            guard generation == model.inputLifeGeneration else {
                model.error = ErrorText(summary: "The session changed. Choose the message again.")
                return
            }
            let life: String
            do { life = try model.setupIncarnation() } catch {
                model.error = ErrorText(error)
                return
            }
            Task {
                // the fork opens over this session, as a page of its own.
                // one id for each place: a second try makes no second fork.
                guard let id = forks.begin(at: seq, life: life) else { return }
                let fork = await model.fork(at: seq, as: id, expectedIncarnation: life)
                // not over another page: this one may have been left
                // while the answer was on its way.
                if forks.end(at: seq, life: life, made: fork != nil), let fork {
                    forked += 1
                    openSession?(SessionRef(server: model.client.endpoint.baseURL, id: fork.id))
                }
            }
        }
        .sensoryFeedback(.success, trigger: forked)
        .sheet(item: $reading) { ReadingSheet(reading: $0) }
        .environment(\.readWhole) { reading = $0 }
        .environment(\.sessionServer, model.client.endpoint.baseURL)
        .background { Announcer(model: model) }
        .task(id: model.planningReconnect) {
            if !seededCapability {
                seededCapability = true
                if let supportsSessionInputs { model.setSessionInputs(supportsSessionInputs) }
            }
            await model.resolveSessionInputs()
            await model.follow()
        }
        .onChange(of: supportsSessionInputs) { _, supported in
            model.setSessionInputs(supported)
        }
        // for the title's menu, which is built before it is opened.
        .task { await model.loadCatalog() }
        .onAppear {
            forks.shown = true
            // only the first arrival: a page come back to, after its room
            // ended with leaving it, waits for a tap like any other.
            if entersLive {
                entersLive = false
                startLive()
            }
        }
        .onDisappear {
            forks.shown = false
            live.end()
        }
    }

    /// Starts a conversation by voice with this session: a room on its
    /// server, which says why when it cannot be had.
    private func startLive() {
        HangWatch.note("live voice asked")
        live.start(
            room: model.client, session: model.id, hold: { model.hold($0) },
            report: { model.error = ErrorText(summary: $0) }
        )
    }

    /// A recorded room stands in for a server's, for looking at one where
    /// nobody can speak; the page that starts a session offers it too.
    static var demoRoom: Bool {
        #if DEBUG
            RoomDemo.isOn
        #else
            false
        #endif
    }

    /// The item page a link opens on this session's own server; nil for
    /// any other link.
    private func gitHubRoute(for url: URL) -> GitHubRoute? {
        guard let owner = sessions.machines.first(where: { $0.client === model.client })
        else { return nil }
        return GitHubRoute.item(for: url, on: owner.id)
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
        HeldPlace.floor(
            target: target.flatMap { model.failed($0) ? nil : $0 },
            measured: anchorAt, visible: visible, peek: Self.peek
        )
    }

    /// The held message.
    private var target: String? {
        anchor
    }

    /// Notes where a message sits, if it is the one held.
    private func mark(_ held: Bool) -> AnchorMark {
        AnchorMark(held: held) { y in
            guard let target, HeldPlace.remeasured(anchorAt, target: target, y: y) else { return }
            HangWatch.note("mark y=\(y) was=\(anchorAt.map { "\($0.y)" } ?? "-")")
            // the held message measured somewhere else than before: the
            // thing that must not happen, put on record with what led to it.
            if let was = anchorAt, was.id == target, abs(was.y - y) > 1 {
                HangWatch.dump("held message moved \(was.y) -> \(y)")
            }
            // the first time after a send, the feed glides the message up;
            // later corrections, as rows above are measured, are not acted
            // out.
            let glides = justSent && !reduceMotion
            justSent = false
            withAnimation(glides ? .smooth(duration: 0.35) : nil) { anchorAt = (target, y) }
        }
    }
}

extension SessionView {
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
                    if model.showsAssistantWelcome {
                        AssistantWelcome(draft: $draft, supportsSchedules: schedules.rows != nil)
                    }
                    EarlierChapter(
                        model: model,
                        keepsPage: !(draft.isEmpty && onlyText && intent.isPlainText && model.outgoing.isEmpty)
                    )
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
                    PendingBubble(text: item.text, images: item.attachments.count)
                        .padding(.top, first ? 0 : Space.passage)
                        .modifier(mark(item.id == pending))
                }
                // what a room's voice says now: here, not where the
                // composer was.
                VoiceTail(model: model, live: live)
                LiveTail(model: model)
            }
            .modifier(DrawAside())
            .coordinateSpace(.named(AnchorMark.space))
            .frame(minHeight: floor, alignment: .top)
            .padding(.horizontal, Space.card)
            .padding(.vertical, Space.close)
            .readingWidth()
            // a new row fades in where it lands.
            .animation(arrival, value: model.lines.count)
        }
        .scrollPosition($position)
        .defaultScrollAnchor(.bottom)
        .defaultScrollAnchor(.bottom, for: .sizeChanges)
        // the title must not read through transcript text at the top.
        // keep the softer fade where the transcript meets the composer.
        .scrollEdgeEffectStyle(.hard, for: .top)
        .scrollEdgeEffectStyle(.soft, for: .bottom)
        // the container's height is already what shows between the bars.
        // something that comes to stand above the composer, a goal's line or
        // a plan's, keeps the end in view through the bottom anchor for size
        // changes alone. a second, explicit scroll to the end on the same
        // shrink competed with it while the floor, made from this height,
        // moved too, a possible layout loop when a plan arrives as Back
        // begins (#1839).
        .onScrollGeometryChange(for: CGFloat.self) { $0.containerSize.height } action: { old, height in
            HangWatch.note("visible \(old) -> \(height)")
            visible = height
        }
        .onChange(of: model.sent) { _, sent in
            // a message sent, or sent again, from here: hold it near the
            // top from now on, measured anew, and come to the end if the
            // feed was elsewhere.
            guard let sent else { return }
            anchor = sent.id
            holdGeneration += 1
            justSent = true
            position.scrollTo(edge: .bottom)
        }
        .onScrollGeometryChange(for: EndReach.self) { g in
            EndReach(
                visible: g.visibleRect, content: g.contentSize.height, under: g.contentInsets.bottom
            )
        } action: { old, reach in
            HangWatch.note("reach \(old) -> \(reach)")
            atBottom = reach.near
        }
        .onScrollPhaseChange { old, new in
            let held = anchor.map { HeldPlace.Ticket(id: $0, generation: holdGeneration) }
            grabbedHold = HeldPlace.grabbed(held, from: old, to: new, was: grabbedHold)
            guard HeldPlace.releases(held, grabbed: grabbedHold, from: old, to: new) else { return }
            HangWatch.note("hold released by a drag")
            anchor = nil
            grabbedHold = nil
        }
        .scrollDismissesKeyboard(.interactively)
        // a reply's link to an issue or pull request opens ev's own page
        // over the chat, which keeps its place under it (#1776).
        .environment(\.openURL, OpenURLAction { url in
            guard let openGitHub, let route = gitHubRoute(for: url) else { return .systemAction }
            openGitHub(route)
            return .handled
        })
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

private struct AssistantWelcome: View {
    @Binding var draft: String
    let supportsSchedules: Bool

    private static let examples = [
        "What’s running on this machine?",
        "What did I work on recently?",
    ]

    var body: some View {
        VStack(alignment: .leading, spacing: Space.close) {
            Text("Your assistant runs on this machine and keeps one ongoing conversation.")
                .foregroundStyle(Theme.inkDim)
            let examples = Self.examples + (supportsSchedules ? [AssistantSchedules.example] : [])
            ForEach(examples, id: \.self) { example in
                Button {
                    guard draft.isEmpty else { return }
                    draft = example
                } label: {
                    Label(example, systemImage: "arrow.turn.down.right")
                        .foregroundStyle(Theme.ink)
                        .multilineTextAlignment(.leading)
                        .frame(minHeight: 44, alignment: .leading)
                        .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .disabled(!draft.isEmpty)
                .accessibilityHint("Fills the message draft without sending")
            }
        }
        .font(.subheadline)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.vertical, Space.block)
    }
}

/// Whether the feed is near its end, with the heights that decided it.
/// The heights are part of the value on purpose. As a session opens, its
/// content is measured in steps, and "near" alone went true, false, true
/// within them: the false was delivered and the true after it was not, so
/// the way to the end stayed on screen over a feed that was at its end.
/// A value that also changes with each step is delivered at the last one.
struct EndReach: Equatable {
    /// How far short of the end the reader may stop and still follow
    /// along: about two lines, so the way back shows once the newest text
    /// is out of sight.
    static let slack: CGFloat = 60

    var near: Bool
    var content: CGFloat
    var visible: CGFloat
    var under: CGFloat

    /// `visible` is the scroll view's visible rect, and `under` its bottom
    /// content inset: the composer and, when it is up, the keyboard. the
    /// visible rect runs on under both, so without taking it off, rows
    /// hidden behind the keyboard counted as seen and the way to the end
    /// never showed (#1774 qa).
    nonisolated init(visible: CGRect, content: CGFloat, under: CGFloat) {
        near = Self.near(shownTo: visible.maxY - under, content: content)
        self.content = content
        self.visible = visible.height
        self.under = under
    }

    /// Whether what shows, down to `shownTo` in the content, reaches
    /// within `slack` of the content's end.
    nonisolated static func near(shownTo: CGFloat, content: CGFloat) -> Bool {
        shownTo >= content - slack
    }
}

/// Haptics and VoiceOver for what a sighted person would glance at.
private struct Announcer: View {
    let model: SessionModel

    var body: some View {
        Color.clear
            .sensoryFeedback(.warning, trigger: model.attentionTick)
            .onChange(of: model.attentionTick) {
                AccessibilityNotification.Announcement(
                    model.state.pendingQuestion != nil ? "The session has a question" : "The session waits for approval"
                ).post()
            }
            .onChange(of: model.state.endedTurns) { old, new in
                guard model.caughtUp, new > old else { return }
                AccessibilityNotification.Announcement("Turn finished").post()
            }
    }
}

/// Reports where a message sits in the feed, when it is the one held. On
/// every message row, so that a row keeps its identity whether or not it
/// is held; and what is measured includes whether it is, so a row that
/// becomes the held one without moving still reports.
struct AnchorMark: ViewModifier {
    static let space = "feed"
    let held: Bool
    let at: (CGFloat) -> Void

    /// A row's measured place in the feed's stack, or nil when it cannot
    /// be one: it lies outside the stack. A row is inside the stack it is
    /// a row of. (A stack that is not found gives no place either.)
    ///
    /// On a phone, right after the first message of a new session, a row
    /// was measured thousands of points down a stack a few lines tall,
    /// while the page was still arriving. The room kept under the message
    /// is made from this number, so the room grew, the next measurement
    /// was as wild, and the two chased each other for minutes with the
    /// app frozen. A number that cannot be true is not acted on.
    nonisolated static func place(_ y: CGFloat, inStackOf height: CGFloat) -> CGFloat? {
        y >= -1 && y <= height ? y : nil
    }

    func body(content: Content) -> some View {
        content
            .onGeometryChange(for: CGFloat?.self) { row in
                guard held, let stack = row.bounds(of: .named(Self.space)) else { return nil }
                return Self.place(row.frame(in: .named(Self.space)).minY, inStackOf: stack.height)
            } action: { y in
                if let y {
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
}

/// A message on its way, drawn as the bubble it is about to become.
struct PendingBubble: View {
    let text: String
    var images = 0

    var body: some View {
        HStack {
            Spacer(minLength: 48)
            // the same bubble as the journal's row, folded alike: a long
            // message does not change height when its record arrives.
            VStack(alignment: .trailing, spacing: 6) {
                if !text.isEmpty || images == 0 {
                    MessageBubble(text: text)
                }
                if images > 0 {
                    Label("\(images) image\(images == 1 ? "" : "s")", systemImage: "photo")
                        .font(.caption2)
                        .foregroundStyle(Theme.inkDim)
                }
            }
        }
    }
}
