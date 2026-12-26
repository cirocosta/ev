import EvKit
import Foundation
import Observation

/// One open session: its folded event stream and the commands we send.
@MainActor @Observable
final class SessionModel {
    let client: EvClient
    let id: String
    private(set) var info: SessionInfo?
    /// The fold of the stream. Views read the derived values below, so a
    /// streamed token does not re-render the whole history.
    @ObservationIgnored private(set) var transcript = Transcript()
    /// The feed's rows, rebuilt only when a durable record changes them.
    private(set) var blocks: [FeedBlock] = []
    /// The feed's rows, one element for each: made here once for each
    /// change of the history, not by the view each time it is drawn.
    private(set) var lines: [FeedLine] = []
    @ObservationIgnored private var projection = FeedProjection()
    @ObservationIgnored private(set) var lineage: String? // the journal life `transcript` is of (#1562).
    /// A room's finished lines, shown at the feed's end until `lines` has
    /// their rows: they leave in the update that installs those.
    private(set) var spoken = LiveRoom.Tail()
    /// What the session's server can run it on, once asked for.
    private(set) var catalog: Catalog?
    /// The message this page last sent, and a count that goes up with each
    /// send and each retry of one: the feed holds that message in view.
    private(set) var sent: Sent?

    /// Bumps with each change of the streamed text: what a view observes.
    private(set) var streamRevision = 0
    /// The streamed text as it was last read, and the revision it is of.
    @ObservationIgnored private var lastRead = (revision: 0, text: "")
    /// The bytes decoded to read the streamed text, for a test to count.
    @ObservationIgnored private(set) var decodedBytes = 0
    private(set) var state = State()
    /// Only the Details sheet observes this independent, compact projection.
    private(set) var linkedChildren: [LinkedChild] = []
    @ObservationIgnored private var linkedRevision: UInt64 = 0
    private(set) var linkedEpoch = 0

    private func publishLinked() {
        guard linkedRevision != transcript.linked.revision else { return }
        linkedRevision = transcript.linked.revision
        linkedChildren = transcript.linked.rows
    }

    /// The text the current model call streamed so far, decoded when it
    /// is read, once for each change. Deltas come in bursts between two
    /// frames: decoded as each came, the whole text so far was decoded
    /// for each one, on the main actor, and drawn once.
    var streamedText: String {
        if lastRead.revision != streamRevision {
            let text = transcript.streamed.text
            decodedBytes += text.utf8.count
            lastRead = (streamRevision, text)
        }
        return lastRead.text
    }

    private(set) var connection: Connection = .connecting
    /// Bumps when an approval or question starts waiting, for haptics.
    private(set) var attentionTick = 0
    /// Set by the first `live` frame, which the server sends after the
    /// replay of the log: the feed then holds the whole session.
    private(set) var replayed = false
    /// The stream has replayed what it missed since it last connected;
    /// before that, a waiting approval may already be decided.
    private(set) var caughtUp = false

    var showsAssistantWelcome: Bool {
        guard caughtUp, let info, let assistant = info.assistant else { return false }
        return info.status != "closed" && assistant.previous == nil
            && lines.isEmpty && outgoing.isEmpty && !state.isRunning
    }

    /// Counts the followers started: the view starts one each time it
    /// appears, and the one before may not have ended yet.
    @ObservationIgnored private(set) var follower = 0
    /// A replay changed rows that are not shown yet.
    @ObservationIgnored private var unpublished = false
    /// How often the rows were made anew, for tests.
    @ObservationIgnored private(set) var projections = 0
    /// Messages sent but not yet acknowledged, and those that failed.
    var outgoing: [Outgoing] {
        outbox.items
    }

    var handoff: PlanHandoff? {
        outbox.handoff
    }

    private let outbox: SessionOutbox
    @ObservationIgnored private var draftAttachmentOwners: [Attachment: String] = [:]

    func rememberDraftAttachments(_ attachments: [Attachment], incarnation: String?) {
        guard let incarnation, !incarnation.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        for attachment in attachments {
            draftAttachmentOwners[attachment] = incarnation
        }
    }

    @ObservationIgnored private var watchedPlanningReceipt: PlanningReceipt?
    private(set) var planningReceiptReached = false

    func watchPlanningReceipt(_ receipt: PlanningReceipt?) {
        watchedPlanningReceipt = receipt
        updatePlanningReceipt()
    }

    private func updatePlanningReceipt() {
        let reached = watchedPlanningReceipt.map {
            lineage == $0.lineage && transcript.cursor >= $0.sequence
        } ?? false
        if reached != planningReceiptReached {
            planningReceiptReached = reached
        }
    }

    private(set) var planningFeedGeneration = 0
    private(set) var planningReconnect = 0

    func reconcilePlanning() {
        linkedEpoch += 1
        caughtUp = false
        planningReconnect += 1
    }

    private var infoRefresh: Task<Void, Never>?
    @ObservationIgnored private var preparation: Task<Void, Never>?
    private var infoDirty = false
    var error: ErrorText?
    /// What the person chose and wrote for the waiting question, kept
    /// while it waits (#1547).
    private(set) var questionDraft: QuestionDraft?
    /// The draft's journal life, while a replay decides whether it stays (#1681).
    @ObservationIgnored private(set) var draftLineage: String?
    var claiming = false // a Take Control on its way: one at a time (#1500).
    /// What this device does about the session's nonblocking question
    /// cards; where each card stands is the journal's (#1890).
    let asks: AsyncQuestions

    /// Sends one command to this session; production uses the client,
    /// tests hold receipts or fail them.
    typealias Submit = @MainActor (Command) async throws -> Void
    let submit: Submit
    /// A page backed by a machine registry must still own this client at dispatch.
    let pairingAvailable: () -> Bool
    /// Updated from the server information the session list already fetched.
    var supportsSessionInputs: Bool? {
        didSet { sendCreatedFirstWhenReady() }
    }

    private var capabilityGeneration = 0

    func setSessionInputs(_ supported: Bool?) {
        capabilityGeneration += 1
        supportsSessionInputs = supported
    }

    func resolveSessionInputs(force: Bool = false) async {
        guard force || supportsSessionInputs == nil else { return }
        capabilityGeneration += 1
        let generation = capabilityGeneration
        supportsSessionInputs = nil
        do {
            let info = try await client.info()
            guard generation == capabilityGeneration else { return }
            supportsSessionInputs = info.supportsSessionInputs
        } catch {
            guard generation == capabilityGeneration else { return }
            if (error as? EvError)?.code == "incompatible" {
                supportsSessionInputs = false
            }
        }
    }

    private(set) var inputLifeGeneration = 0

    /// A first message waits here until the view follows the session:
    /// SwiftUI may build models it then discards, which must send nothing.
    @ObservationIgnored private var first: Outgoing?
    @ObservationIgnored private var firstSent = false
    @ObservationIgnored private let createdFirst: Bool
    /// Made a moment ago with no first message, as one begun by voice is.
    @ObservationIgnored private let fresh: Bool
    /// Where the first message waits on the phone until the server has it.
    @ObservationIgnored let firsts: FirstInputs
    /// The first message `firsts` keeps, whether to look for one an earlier
    /// launch kept, and one found unsent, for the person (SessionModel+First).
    @ObservationIgnored var tracked: String?
    @ObservationIgnored let recovers: Bool
    var recovered: FirstInput?
    var recoveredDiscarded = false
    /// A recovered message's images are on their way up.
    @ObservationIgnored var uploadingRecovered = false

    /// `first` shows at once and is sent once followed, using the id kept in
    /// `firsts`. `fresh` identifies a new session with no first message.
    init(
        client: EvClient, id: String, info: SessionInfo?, first: String? = nil, firstID: String? = nil,
        firstAttachments: [Attachment] = [], planning: Bool = false, fresh: Bool = false, recovers: Bool = false,
        firstIncarnation: String? = nil, firstPlanningReceipt: PlanningReceipt? = nil,
        firsts: FirstInputs = .shared, submit: Submit? = nil, asks: AsyncQuestions? = nil,
        pairingAvailable: @escaping () -> Bool = { true }
    ) {
        self.client = client
        self.id = id
        self.asks = asks ?? AsyncQuestions(client: client, session: id)
        self.info = info
        self.fresh = fresh
        createdFirst = firstIncarnation != nil
        self.recovers = recovers
        self.firsts = firsts
        tracked = firstID.flatMap { $0.isEmpty ? nil : $0 }
        supportsSessionInputs = nil
        self.pairingAvailable = pairingAvailable
        self.submit = submit ?? { try await client.commandClaiming(id, $0) }
        // The outbox alone decides whether a fresh input can take control.
        outbox = SessionOutbox(sendCommand: submit ?? { try await client.command(id, $0) })
        // A new start has the server's Plan receipt before this follow begins.
        state.planning = planning
        let text = first?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if !text.isEmpty || !firstAttachments.isEmpty {
            let item = Outgoing(
                id: tracked ?? EvID.make(), text: text, mode: .queue, attachments: firstAttachments, turn: nil,
                expectedIncarnation: firstIncarnation ?? inputIncarnation,
                planningReceipt: firstPlanningReceipt,
                expectedPlanning: firstPlanningReceipt == nil ? nil : true
            )
            self.first = item
            outbox.append(item)
            sent = Sent(id: item.id)
        }
    }
}

extension SessionModel {
    /// Follows the stream until the task is cancelled.
    func follow() async {
        // once: the follow task restarts whenever the view reappears.
        if var first, !firstSent {
            if let kept = await keptFirst(first.id) {
                first.restoreGuards(kept, created: createdFirst)
            }
            self.first = first
            outbox.updateFirst(first)
            if createdFirst {
                sendCreatedFirstWhenReady()
            } else {
                firstSent = true
                Task { await outbox.deliver(first.id, in: self) }
            }
        }
        scheduleInfoRefresh(delay: .zero)
        let mine = beginFollowing()
        let reconnect = planningReconnect
        // on every way out: an early return is this follower's end too,
        // and a newer follower's is left to it.
        defer { endFollowing(mine) }
        var keptSincePause = 0
        for await element in client.follow(id, after: transcript.cursor, lineage: lineage) {
            // the view came back and follows anew: what this follower
            // still holds of its stream, the new one asked for too.
            guard mine == follower, reconnect == planningReconnect else { return }
            guard case let .events(kept) = element else {
                receive(element)
                continue
            }
            guard await fold(kept: kept, as: mine, reconnect: reconnect, sincePause: &keptSincePause)
            else { return }
        }
    }

    private func sendCreatedFirstWhenReady() {
        guard createdFirst, !firstSent, caughtUp, supportsSessionInputs != nil, let first else { return }
        firstSent = true
        guard outbox.ready(first, in: self) else { return }
        Task { await outbox.deliver(first.id, in: self) }
    }

    /// Starts a follower, and names it. Its stream replays what the feed
    /// missed while nobody followed, so the feed is not caught up, though
    /// the follower before left it so: the records that come are held
    /// until the replay is in and become rows once, not once each. The
    /// rows shown and the messages on their way stay as they are.
    func beginFollowing() -> Int {
        follower += 1
        linkedEpoch += 1
        caughtUp = false
        return follower
    }

    /// The follower `mine` ended: the session left the screen, and
    /// nothing waits for its messages. Nobody follows now, so the feed is
    /// no longer known to be caught up, and what needs that, such as
    /// trying a failed turn again, waits for the next follower's replay.
    /// Not when a newer follower took over: all this is that one's.
    func endFollowing(_ mine: Int) {
        guard mine == follower else { return }
        preparation?.cancel()
        linkedEpoch += 1
        caughtUp = false
    }

    /// Folds one element of the event stream into the session.
    func receive(_ element: EvClient.StreamElement) {
        switch element {
        case .connected:
            linkedEpoch += 1
            // open, but live only once caught up: a new connection replays what the last one missed.
            caughtUp = false
            if connection == .reconnecting {
                let generation = capabilityGeneration
                Task {
                    guard generation == capabilityGeneration else { return }
                    await resolveSessionInputs(force: true)
                }
            }
        case .disconnected:
            linkedEpoch += 1
            connection = .reconnecting
            caughtUp = false
            capabilityGeneration += 1
            supportsSessionInputs = nil
        case let .named(named):
            if lineage != named {
                linkedEpoch += 1
                caughtUp = false
            }
            lineage = named // another life: the held draft and its banner go now (#1718).
            updatePlanningReceipt()
            if draftLineage.map({ $0 != named }) == true {
                (questionDraft, draftLineage) = (nil, nil)
            }
        case .reset:
            linkedEpoch += 1
            inputLifeGeneration += 1
            let held = holdForReplay()
            (transcript, lineage, spoken) = (Transcript(), nil, LiveRoom.Tail()) // its captions too (#1562).
            linkedRevision = 0
            linkedChildren = []
            // the log starts over, and may lack what the last replay recorded: those sends stay until it does.
            outbox.resetReplay()
            updatePlanningReceipt()
            preparation?.cancel()
            caughtUp = false
            ToolSummaries.shared.startedOver(phraseScope)
            publish(rows: true)
            (questionDraft, draftLineage) = (held?.0, held?.1)
        case let .event(e):
            apply(e)
        case let .events(kept):
            kept.forEach(apply)
        case let .failed(e):
            linkedEpoch += 1
            // nothing follows the session any more.
            connection = .failed(ErrorText(e) ?? "The session's stream ended.")
            caughtUp = false
        }
    }

    private func apply(_ e: Event) {
        let waiting = transcript.pendingApproval?.id ?? transcript.pendingQuestion?.id
        let previousLife = transcript.incarnation
        let change = transcript.apply(e)
        if previousLife != transcript.incarnation {
            inputLifeGeneration += 1
            linkedEpoch += 1
        }
        if case .live = e.payload {
            publishLinked()
        } else if caughtUp {
            publishLinked()
        }
        updatePlanningReceipt()
        if case .live = e.payload {
            // the replay is in: its records become rows once, here. a row
            // fold per replayed record made opening a long session cost
            // the square of its length, on the main actor, mid-push. a
            // replay that brought no row leaves the rows shown as they are.
            publish(rows: unpublished, text: true)
        } else if !caughtUp {
            unpublished = unpublished || change.contains(.rows)
        } else {
            // only what the event changed: a setting, a ping or a record
            // already held projects no row and decodes no text, and the
            // lines before the first item it touched are kept.
            publish(rows: change.contains(.rows), text: change.contains(.text), touched: transcript.touched)
        }
        switch e.payload {
        case .live:
            finishReplay()
        case let .input(input):
            outbox.recorded(input.id, in: self)
        case let .message(message) where message.role == "user" && !message.input.isEmpty:
            outbox.observeHandoff(message.input, status: .delivered, incarnation: transcript.incarnation)
        case let .discard(discard):
            outbox.observeHandoff(discard.input, status: .discarded, incarnation: transcript.incarnation)
        case .turnEnd, .settings:
            scheduleInfoRefresh()
        case .other where e.type == "close" || e.type == "labels.set":
            scheduleInfoRefresh()
        default:
            break
        }
        let now = transcript.pendingApproval?.id ?? transcript.pendingQuestion?.id
        if caughtUp, let now, now != waiting {
            attentionTick += 1
        }
    }

    private func finishReplay() {
        if !replayed {
            prepareMessages()
            if recovers { // the journal is in: see SessionModel+First.
                Task { await recoverFirst() }
            }
        }
        replayed = true
        caughtUp = true
        sendCreatedFirstWhenReady()
        // caught up after a launch or a reconnect: an operation on a
        // card whose receipt was lost goes again, as itself.
        let asks = asks
        Task { await asks.recover() }
        planningFeedGeneration += 1
        connection = .live
        outbox.publishReplay()
    }

    /// `touched` is the first item the event changed, when the rows are
    /// published for one event; without it they are all made anew.
    private func publish(rows: Bool, text: Bool = true, touched: Int? = nil) {
        if rows {
            FrameMeter.note("rows")
            (unpublished, projections) = (false, projections + 1)
            blocks = transcript.blocks
            // the lines before the turn that changed are kept.
            projection.update(blocks, touched: touched)
            lines = projection.lines
            let published = transcript.latestNamedVoice
            if published != spoken.shownThrough {
                let transcript = transcript
                spoken.show(through: published) { transcript.records($0, through: published) }
            }
            HangWatch.note("rows from=\(touched.map(String.init) ?? "all") lines=\(lines.count)")
        }
        if text {
            // only said: the text is decoded when a view reads it.
            streamRevision += 1
        }
        let next = State(transcript)
        // a draft is of one question: another one, or none, starts anew.
        if !keepsDraft(for: next.pendingQuestion) {
            questionDraft = next.pendingQuestion.map(QuestionDraft.init)
        }
        draftLineage = nil
        if next != state {
            FrameMeter.note("state")
            state = next
        }
    }

    /// Refreshes the entry once for a burst of records, off the event
    /// loop, so a replay never waits on a request per record.
    ///
    /// One fetch runs at a time; a change that arrives during it marks
    /// the entry dirty, so another fetch follows and no change is missed.
    private func scheduleInfoRefresh(delay: Duration = .milliseconds(400)) {
        infoDirty = true
        guard infoRefresh == nil else { return }
        infoRefresh = Task {
            try? await Task.sleep(for: delay)
            while infoDirty, !Task.isCancelled {
                infoDirty = false
                if let s = try? await client.session(id) {
                    FrameMeter.note("info")
                    info = s
                }
            }
            infoRefresh = nil
        }
    }

    func refreshInfo() async {
        scheduleInfoRefresh(delay: .zero)
        await infoRefresh?.value
    }

    var title: String {
        info?.displayTitle ?? "Session"
    }

    /// A new session holds nothing to replay: its feed can show at once.
    var isNew: Bool {
        first != nil || fresh
    }

    /// Styles the replayed messages before their rows exist, in the
    /// background, so the first scroll back through history builds rows
    /// without parsing Markdown on the main actor.
    func prepareMessages() {
        // the newest messages, up to a bound of count and of text: a long
        // session is not walked whole on the main actor for this.
        var sources: [String] = []
        var bytes = 0
        for item in transcript.items.reversed() {
            // a run's label is drawn as plain text, never as Markdown.
            guard case let .assistant(text) = item.kind, !item.isPreamble else { continue }
            sources.append(text)
            bytes += text.utf8.count
            if sources.count >= 500 || bytes >= 1 << 20 {
                break
            }
        }
        preparation?.cancel()
        preparation = Task.detached(priority: .utility) { [sources] in
            await MarkdownText.prepare(sources)
        }
    }

    /// A room's voice finished `lines`: see `spoken`.
    func hold(_ lines: [LiveRoom.Finals.Said]) {
        let transcript = transcript
        let published = spoken.shownThrough
        spoken.hold(lines) { transcript.records($0, through: published) }
    }

    func showsSpokenRow(_ key: LiveRoom.LineKey) -> Bool {
        transcript.records(key, through: spoken.shownThrough)
    }

    /// Asks the server what it can run sessions on, once.
    func loadCatalog() async {
        if catalog == nil {
            catalog = try? await client.catalog()
        }
    }
}

extension SessionModel {
    /// Sends a message as an outgoing item with its own input id, apart
    /// from the editable draft. A failure keeps it here to retry with the
    /// same id, so a lost receipt can never run it twice.
    @discardableResult
    func send(
        _ text: String, mode: InputTarget, attachments: [Attachment] = [], planRevision: String? = nil,
        planningReceipt: PlanningReceipt? = nil, expectedPlanning: Bool? = nil, captureSelection: Bool = true
    ) -> String? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty || !attachments.isEmpty, mode.turn != "" else { return nil }
        if !attachments.isEmpty {
            let life: String
            do { life = try setupIncarnation() } catch {
                self.error = ErrorText(error)
                return nil
            }
            guard attachments.allSatisfy({ draftAttachmentOwners[$0] == life }) else {
                error = ErrorText(summary: "The session changed. Remove the photos and add them again before sending.")
                return nil
            }
        }
        var receipt = planningReceipt
        var expected = expectedPlanning
        if captureSelection, mode.turn == nil, receipt == nil, planRevision == nil {
            guard let lineage = confirmedLineage else {
                error = ErrorText(summary: "Wait for the current session feed before sending.")
                return nil
            }
            receipt = PlanningReceipt(lineage: lineage, sequence: transcript.cursor)
            expected = state.planningSelected
        }
        guard expected == nil || (mode.turn == nil && receipt != nil) else { return nil }
        let item = Outgoing(
            id: EvID.make(),
            text: trimmed,
            mode: mode.wire,
            attachments: attachments,
            turn: mode.turn,
            expectedIncarnation: inputIncarnation,
            inputGeneration: inputLifeGeneration,
            planRevision: planRevision,
            planningReceipt: receipt,
            expectedPlanning: expected
        )
        outbox.append(item)
        sent = Sent(id: item.id, revision: (sent?.revision ?? 0) + 1)
        Task { await outbox.deliver(item.id, in: self, takeControlOnRefusal: true) }
        return item.id
    }

    /// What a steer says when its turn ended before it arrived.
    static let missedTurn = "Its turn ended before it arrived."

    func retry(_ item: Outgoing) {
        guard outbox.beginRetry(item.id) else { return }
        // sent again: it is the message to hold in view once more.
        sent = Sent(id: item.id, revision: (sent?.revision ?? 0) + 1)
        Task {
            if supportsSessionInputs != true {
                await resolveSessionInputs(force: true)
            }
            await outbox.deliver(item.id, in: self)
        }
    }

    /// Sends the first message an earlier launch kept, as it was kept.
    func adopt(_ input: FirstInput) {
        let text = input.text.trimmingCharacters(in: .whitespacesAndNewlines)
        let item = Outgoing(
            id: input.id,
            text: text,
            mode: .queue,
            attachments: input.attachments,
            turn: nil,
            expectedIncarnation: input.expectedIncarnation,
            planningReceipt: input.planningReceipt,
            expectedPlanning: input.planningReceipt == nil ? nil : true,
            uncertain: input.attempted
        )
        (first, tracked) = (item, input.id)
        outbox.append(item)
        Task { await outbox.deliver(item.id, in: self) }
    }

    /// Drops a message the server refused, handing it back whole, text
    /// and attachments, for editing. One whose delivery is unknown stays:
    /// edited and sent anew it could arrive twice, once under each id.
    func takeBack(_ item: Outgoing, forEditing: Bool = true) -> Outgoing? {
        outbox.takeBack(item.id, forEditing: forEditing)
    }

    /// The send of `id`, or of what took its place, failed.
    func failed(_ id: String) -> Bool {
        outgoing.contains { $0.id == id && $0.failure != nil }
    }

    /// Accepts the plan as read; how it went is in `handoff`. While an
    /// earlier handoff is unresolved, that one is sent again in its place.
    func accept(plan file: FileContent) async {
        await outbox.accept(plan: file, in: self)
    }
}
