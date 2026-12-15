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

    struct Sent: Equatable {
        var id: String
        var revision = 0
    }

    /// Bumps with each change of the streamed text: what a view observes.
    private(set) var streamRevision = 0
    /// The streamed text as it was last read, and the revision it is of.
    @ObservationIgnored private var lastRead = (revision: 0, text: "")
    /// The bytes decoded to read the streamed text, for a test to count.
    @ObservationIgnored private(set) var decodedBytes = 0
    private(set) var state = State()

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
    /// Counts the followers started: the view starts one each time it
    /// appears, and the one before may not have ended yet.
    @ObservationIgnored private(set) var follower = 0
    /// A replay changed rows that are not shown yet.
    @ObservationIgnored private var unpublished = false
    /// How often the rows were made anew, for tests.
    @ObservationIgnored private(set) var projections = 0
    /// Messages sent but not yet acknowledged, and those that failed.
    private(set) var outgoing: [Outgoing] = []
    @ObservationIgnored private var draftAttachmentOwners: [Attachment: String] = [:]

    func rememberDraftAttachments(_ attachments: [Attachment], incarnation: String?) {
        guard let incarnation, !incarnation.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        for attachment in attachments { draftAttachmentOwners[attachment] = incarnation }
    }

    struct PlanningReceipt: Codable, Hashable {
        let lineage: String
        let sequence: UInt64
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
        if reached != planningReceiptReached { planningReceiptReached = reached }
    }

    var canSendPlanningDraft: Bool { caughtUp && planningReceiptReached && state.planningSelected }
    private(set) var planningFeedGeneration = 0
    private(set) var planningReconnect = 0

    func reconcilePlanning() {
        caughtUp = false
        planningReconnect += 1
    }

    func planningFeedReplayed(after generation: Int) -> Bool {
        caughtUp && planningFeedGeneration > generation && lineage != nil
    }

    func confirmsPlanning(_ receipt: PlanningReceipt, enabled: Bool = true, selected: Bool = true) -> Bool {
        caughtUp && !receipt.lineage.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && lineage == receipt.lineage && transcript.cursor >= receipt.sequence
            && (selected ? state.planningSelected : state.planning) == enabled
    }

    struct Outgoing: Identifiable, Equatable {
        let id: String
        let text: String
        let mode: Command.InputMode
        let attachments: [Attachment]
        let turn: String?
        var expectedIncarnation: String?
        var planRevision: String?
        var planningReceipt: PlanningReceipt?
        var expectedPlanning: Bool?
        var failure: String?
        /// The last authoritative input disposition, when observed.
        var disposition: SessionInput.Status?
        var discarded: Bool { disposition == .discarded }
        /// The server answered and refused it: nothing was recorded, so it
        /// can be edited and sent again as something new. A failure without
        /// this, a lost connection or a timeout, leaves delivery unknown:
        /// the server may hold it, so it can only be retried as itself.
        var rejected = false
        /// An attempt ended without the server's word. From then on a
        /// refusal proves nothing either: the first attempt may be the
        /// one recorded.
        var uncertain = false
        /// The server took it. It stays on screen, with nothing to retry,
        /// until its journal record shows as a row: a receipt can arrive
        /// before that record does.
        var acknowledged = false
    }

    /// The last handoff of a reviewed plan. The session holds it, not the
    /// sheet: one whose answer was lost is sent again as the same input.
    private(set) var handoff: PlanHandoff?
    private var infoRefresh: Task<Void, Never>?
    @ObservationIgnored private var preparation: Task<Void, Never>?
    /// Sends a replay has recorded, which leave when its rows are published.
    @ObservationIgnored private var recorded: Set<String> = []
    @ObservationIgnored private var reconciling: Set<String> = []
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

    enum Connection: Equatable {
        case connecting
        case live
        case reconnecting
        case failed(ErrorText)
    }

    /// Sends one command to this session; production uses the client,
    /// tests hold receipts or fail them.
    typealias Submit = @MainActor (Command) async throws -> Void
    let submit: Submit
    private let submitWithoutClaim: Submit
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
            if (error as? EvError)?.code == "incompatible" { supportsSessionInputs = false }
        }
    }

    var inputIncarnation: String? {
        let life = !transcript.incarnation.isEmpty || transcript.cursor > 0 || replayed
            ? transcript.incarnation : (info?.incarnation ?? "")
        return life.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : life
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
        firsts: FirstInputs = .shared, submit: Submit? = nil, asks: AsyncQuestions? = nil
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
        self.supportsSessionInputs = nil
        self.submit = submit ?? { try await client.commandClaiming(id, $0) }
        // Plan input must not silently claim and repost after the feed check.
        self.submitWithoutClaim = submit ?? { try await client.command(id, $0) }
        // A new start has the server's Plan receipt before this follow begins.
        state.planning = planning
        let text = first?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if !text.isEmpty || !firstAttachments.isEmpty {
            let item = Outgoing(
                id: tracked ?? EvID.make(), text: text, mode: .queue, attachments: firstAttachments, turn: nil,
                expectedIncarnation: firstIncarnation ?? (info?.incarnation.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false
                    ? info?.incarnation : nil), planningReceipt: firstPlanningReceipt,
                expectedPlanning: firstPlanningReceipt == nil ? nil : true
            )
            self.first = item
            outgoing = [item]
            sent = Sent(id: item.id)
        }
    }

    /// Follows the stream until the task is cancelled.
    func follow() async {
        // once: the follow task restarts whenever the view reappears.
        if var first, !firstSent {
            let ref = SessionRef(server: client.endpoint.baseURL, id: id)
            if let kept = await firsts.pending(ref, pairing: client.endpoint.pairing), kept.input.id == first.id {
                if kept.input.expectedIncarnation == first.expectedIncarnation {
                    first.uncertain = kept.input.attempted
                    first.planningReceipt = kept.input.planningReceipt
                    first.expectedPlanning = kept.input.planningReceipt == nil ? nil : true
                    if kept.input.requiresPlanning && kept.input.planningReceipt == nil { first.expectedIncarnation = nil }
                } else if kept.input.expectedIncarnation != nil {
                    first.uncertain = true
                } else if createdFirst {
                    first.expectedIncarnation = nil
                    first.uncertain = true
                }
            }
            self.first = first
            if let i = outgoing.firstIndex(where: { $0.id == first.id }) { outgoing[i] = first }
            if createdFirst { sendCreatedFirstWhenReady() } else {
                firstSent = true
                Task { await deliver(first) }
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
        guard inputAvailable(first.expectedIncarnation) else {
            firstSent = true
            markUnavailable(first.id)
            return
        }
        if !planningInputReady(first) {
            firstSent = true
            return
        }
        firstSent = true
        Task { await deliver(first) }
    }

    private func apply(_ e: Event) {
        let waiting = transcript.pendingApproval?.id ?? transcript.pendingQuestion?.id
        let previousLife = transcript.incarnation
        let change = transcript.apply(e)
        if previousLife != transcript.incarnation { inputLifeGeneration += 1 }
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
            // the rows of the replay were just published: the sends it
            // recorded leave with them, in one update.
            if !recorded.isEmpty {
                outgoing.removeAll { recorded.contains($0.id) }
                recorded = []
            }
        case let .input(input):
            // the journal owns acceptance: a recorded input settles its
            // send even when the receipt was lost, so it is never retried.
            if handoff?.expectedIncarnation.map({ !$0.isEmpty && $0 == transcript.incarnation }) ?? true {
                handoff?.recorded(input.id)
            }
            let life = outgoing.first(where: { $0.id == input.id })?.expectedIncarnation
                ?? (input.id == recovered?.id ? recovered?.expectedIncarnation : nil)
            let sameLife = life.map { !$0.isEmpty && $0 == transcript.incarnation } ?? false
            let awaitingGuarded = outgoing.contains {
                $0.id == input.id && $0.expectedIncarnation != nil && $0.failure == nil && !$0.acknowledged
            }
            if sameLife && !awaitingGuarded && !reconciling.contains(input.id)
                && (input.id == tracked || input.id == recovered?.id)
            {
                Task { await settleFirst(input.id, incarnation: life) }
            }
            if caughtUp {
                outgoing.removeAll { $0.id == input.id && sameLife }
            } else if sameLife && outgoing.contains(where: { $0.id == input.id }) {
                // a replay holds its rows until it is in. a send it records
                // stays on screen until then, or its bubble would vanish
                // before its row appeared. only sends of this view: a long
                // history holds many inputs that are none of them.
                recorded.insert(input.id)
            }
        case let .message(message) where message.role == "user" && !message.input.isEmpty:
            if handoff?.expectedIncarnation.map({ !$0.isEmpty && $0 == transcript.incarnation }) ?? true {
                handoff?.observed(message.input, status: .delivered)
            }
        case let .discard(discard):
            if handoff?.expectedIncarnation.map({ !$0.isEmpty && $0 == transcript.incarnation }) ?? true {
                handoff?.discarded(discard.input)
            }
        case .turnEnd, .settings:
            scheduleInfoRefresh()
        default:
            break
        }
        let now = transcript.pendingApproval?.id ?? transcript.pendingQuestion?.id
        if caughtUp, let now, now != waiting {
            attentionTick += 1
        }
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
        var next = State(
            runningTurn: transcript.runningTurn.flatMap { $0.isEmpty ? nil : $0 },
            startedAt: transcript.turnStartedAt,
            pendingApproval: transcript.pendingApproval,
            pendingQuestion: transcript.pendingQuestion,
            activity: transcript.activity,
            endedTurns: transcript.endedTurns,
            itemCount: transcript.items.count, failedLast: transcript.failedLast
        )
        next.waitingCards = transcript.cards.waiting
        // the newest tool call, even when a queued message came after it.
        next.runningTool = runningTool
        next.goal = transcript.goal
        next.planning = transcript.planning
        next.planningPending = transcript.planningPending
        next.proposal = transcript.plan.proposal
        (next.checklist, next.milestones) = (transcript.checklist, transcript.milestones)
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
                if var s = try? await client.session(id) {
                    s.projectName = info?.projectName ?? ""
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

    // MARK: commands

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
            guard caughtUp, let lineage, !lineage.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                error = ErrorText(summary: "Wait for the current session feed before sending.")
                return nil
            }
            receipt = PlanningReceipt(lineage: lineage, sequence: transcript.cursor)
            expected = state.planningSelected
        }
        guard (mode.turn == nil || expected == nil), (expected == nil || receipt != nil) else { return nil }
        let item = Outgoing(
            id: EvID.make(),
            text: trimmed,
            mode: mode.wire,
            attachments: attachments,
            turn: mode.turn,
            expectedIncarnation: inputIncarnation,
            planRevision: planRevision,
            planningReceipt: receipt,
            expectedPlanning: expected
        )
        outgoing.append(item)
        sent = Sent(id: item.id, revision: (sent?.revision ?? 0) + 1)
        Task { await deliver(item) }
        return item.id
    }

    /// What a steer says when its turn ended before it arrived.
    static let missedTurn = "Its turn ended before it arrived."

    func retry(_ item: Outgoing) {
        guard let i = outgoing.firstIndex(where: { $0.id == item.id }), outgoing[i].failure != nil,
              !outgoing[i].discarded else { return }
        outgoing[i].failure = nil
        outgoing[i].rejected = false
        // sent again: it is the message to hold in view once more.
        sent = Sent(id: item.id, revision: (sent?.revision ?? 0) + 1)
        // find it again by id when the task runs: taking back another
        // message can shift the list first, and a message taken back
        // meanwhile is not sent.
        Task {
            if supportsSessionInputs != true { await resolveSessionInputs(force: true) }
            guard let pending = outgoing.first(where: { $0.id == item.id }) else { return }
            await deliver(pending)
        }
    }

    /// Sends the first message an earlier launch kept, as it was kept.
    func adopt(_ input: FirstInput) {
        let text = input.text.trimmingCharacters(in: .whitespacesAndNewlines)
        let item = Outgoing(id: input.id, text: text, mode: .queue, attachments: input.attachments, turn: nil,
                            expectedIncarnation: input.expectedIncarnation, planningReceipt: input.planningReceipt,
                            expectedPlanning: input.planningReceipt == nil ? nil : true, uncertain: input.attempted)
        (first, tracked) = (item, input.id)
        outgoing.append(item)
        Task { await deliver(item) }
    }

    static let upgradeMessage = "Upgrade the server to send messages or change session controls."
    static let missingInputIdentity = "The session identity was unavailable. Edit this message to send a new one."

    func inputAvailable(_ incarnation: String?) -> Bool {
        guard supportsSessionInputs == true, let incarnation,
              !incarnation.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return false }
        return inputIncarnation == incarnation
    }

    func setupIncarnation() throws -> String {
        if supportsSessionInputs == false {
            throw EvError(status: 0, code: "upgrade_required", message: Self.upgradeMessage)
        }
        guard let incarnation = inputIncarnation, inputAvailable(incarnation) else {
            throw EvError(status: 0, code: "incarnation_unavailable", message: "The session identity or server capability is unavailable. Reconnect and try again.")
        }
        return incarnation
    }

    private func markUnavailable(_ input: String, attempted: Bool = false) {
        guard let i = outgoing.firstIndex(where: { $0.id == input }) else { return }
        outgoing[i].uncertain = outgoing[i].uncertain || attempted
        outgoing[i].rejected = !outgoing[i].uncertain
        if supportsSessionInputs == false {
            outgoing[i].failure = Self.upgradeMessage
        } else if outgoing[i].expectedIncarnation == nil && !outgoing[i].uncertain {
            outgoing[i].failure = Self.missingInputIdentity
        } else if outgoing[i].uncertain {
            outgoing[i].failure = "Delivery is unconfirmed. Reconnect to the original session before retrying."
        } else {
            outgoing[i].failure = "The session identity or server capability is unavailable. Reconnect and retry."
        }
    }

    private func inputRecorded(_ input: String, incarnation: String?, lineage: String? = nil) async -> SessionInput? {
        guard let incarnation, inputAvailable(incarnation),
              let found = try? await client.input(id, id: input),
              found.incarnation == incarnation, lineage.map({ found.lineage == $0 }) ?? true,
              inputAvailable(incarnation)
        else { return nil }
        return found
    }

    private func reconcileInput(_ item: Outgoing) async -> Bool {
        guard reconciling.insert(item.id).inserted else { return false }
        defer { reconciling.remove(item.id) }
        guard let incarnation = item.expectedIncarnation,
              let found = await inputRecorded(item.id, incarnation: incarnation, lineage: item.planningReceipt?.lineage)
        else { return false }
        if found.status == .discarded {
            // A replay can publish the accepted input while this lookup is in flight.
            if !outgoing.contains(where: { $0.id == item.id }) { outgoing.append(item) }
            if let i = outgoing.firstIndex(where: { $0.id == item.id }) {
                outgoing[i].disposition = .discarded
                outgoing[i].failure = "The message was discarded before delivery."
                outgoing[i].rejected = true
                outgoing[i].uncertain = false
                outgoing[i].acknowledged = false
            }
            return true
        }
        await settleFirst(item.id, incarnation: incarnation)
        guard inputAvailable(incarnation) else { return false }
        if let i = outgoing.firstIndex(where: { $0.id == item.id }) {
            outgoing[i].disposition = found.status
            outgoing[i].acknowledged = true
        }
        return true
    }

    private func planningInputReady(_ item: Outgoing) -> Bool {
        guard let receipt = item.planningReceipt, !item.uncertain,
              !confirmsPlanning(receipt, enabled: item.expectedPlanning ?? true, selected: item.expectedPlanning != nil)
        else { return true }
        if let i = outgoing.firstIndex(where: { $0.id == item.id }) {
            let mode = item.expectedPlanning == false ? "Go mode" : "Plan"
            outgoing[i].failure = "\(mode) is not confirmed. No message sent on this attempt."
            outgoing[i].rejected = !outgoing[i].uncertain
        }
        return false
    }

    private func deliver(_ item: Outgoing) async {
        await holdFirst(item.id, at: "send")
        guard var item = outgoing.first(where: { $0.id == item.id }) else { return }
        if item.id == tracked {
            let ref = SessionRef(server: client.endpoint.baseURL, id: id)
            let kept = await firsts.pending(ref, pairing: client.endpoint.pairing)
            if kept?.input.id == item.id, kept?.input.requiresPlanning == true, kept?.input.planningReceipt == nil {
                if let i = outgoing.firstIndex(where: { $0.id == item.id }) {
                    outgoing[i].failure = "Plan confirmation is unavailable. Copy this message to a new draft."
                    outgoing[i].rejected = !outgoing[i].uncertain
                }
                return
            }
            if kept?.input.id == item.id, let life = kept?.input.expectedIncarnation, !life.isEmpty {
                guard item.expectedIncarnation == life else {
                    if let i = outgoing.firstIndex(where: { $0.id == item.id }) { outgoing[i].uncertain = true }
                    markUnavailable(item.id)
                    return
                }
                item.uncertain = kept?.input.attempted ?? true
                item.planningReceipt = kept?.input.planningReceipt
                item.expectedPlanning = item.planningReceipt == nil ? nil : true
            } else if let life = item.expectedIncarnation {
                do {
                    try await firsts.pin(life, input: item.id, at: ref, pairing: client.endpoint.pairing)
                } catch {
                    if let i = outgoing.firstIndex(where: { $0.id == item.id }) {
                        outgoing[i].failure = "Could not keep the first message's session identity."
                    }
                    return
                }
            }
            guard let i = outgoing.firstIndex(where: { $0.id == item.id }) else { return }
            outgoing[i].expectedIncarnation = item.expectedIncarnation
            outgoing[i].planningReceipt = item.planningReceipt
            outgoing[i].expectedPlanning = item.expectedPlanning
            outgoing[i].uncertain = item.uncertain
        }
        guard inputAvailable(item.expectedIncarnation) else {
            markUnavailable(item.id)
            return
        }
        if item.uncertain, await reconcileInput(item) { return }
        guard inputAvailable(item.expectedIncarnation) else {
            markUnavailable(item.id)
            return
        }
        guard planningInputReady(item) else { return }
        guard let incarnation = item.expectedIncarnation else { markUnavailable(item.id); return }
        if item.id == tracked {
            do {
                try await firsts.markAttempted(item.id, life: incarnation, text: item.text, attachments: item.attachments,
                                               planningReceipt: item.planningReceipt,
                                               at: SessionRef(server: client.endpoint.baseURL, id: id),
                                               pairing: client.endpoint.pairing)
            } catch {
                if let i = outgoing.firstIndex(where: { $0.id == item.id }) {
                    outgoing[i].failure = "Could not keep the first message before sending."
                    outgoing[i].rejected = !outgoing[i].uncertain
                }
                return
            }
            guard inputAvailable(incarnation) else { markUnavailable(item.id); return }
            guard outgoing.contains(where: { $0.id == item.id }), planningInputReady(item) else { return }
        }
        do {
            if let receipt = item.planningReceipt {
                let command = Command.submitPlanGuarded(
                    id: item.id, text: item.text, mode: item.mode, attachments: item.attachments,
                    turn: item.turn, lineage: receipt.lineage, expectedIncarnation: incarnation,
                    expectedPlanning: item.expectedPlanning
                )
                do {
                    try await submitWithoutClaim(command)
                } catch let refusal as EvError where item.expectedPlanning != nil && item.id != tracked && !item.uncertain
                    && refusal.status == 409 && refusal.code == "not_controller" {
                    guard inputAvailable(incarnation) else { markUnavailable(item.id); return }
                    guard outgoing.contains(where: { $0.id == item.id }), planningInputReady(item) else { return }
                    try await submitWithoutClaim(.claimControlGuarded(expectedIncarnation: incarnation))
                    guard inputAvailable(incarnation) else { markUnavailable(item.id); return }
                    guard outgoing.contains(where: { $0.id == item.id }), planningInputReady(item) else { return }
                    try await submitWithoutClaim(command)
                }
            } else if item.uncertain {
                // An earlier attempt may have succeeded; do not claim on retry.
                try await submitWithoutClaim(item.command(incarnation: incarnation))
            } else {
                try await submit(item.command(incarnation: incarnation))
            }
            guard inputAvailable(item.expectedIncarnation) else {
                markUnavailable(item.id, attempted: true)
                return
            }
            await holdFirst(item.id, at: "receipt")
            guard inputAvailable(item.expectedIncarnation) else {
                markUnavailable(item.id, attempted: true)
                return
            }
            await settleFirst(item.id, incarnation: item.expectedIncarnation)
            guard inputAvailable(item.expectedIncarnation) else {
                markUnavailable(item.id, attempted: true)
                return
            }
            if let i = outgoing.firstIndex(where: { $0.id == item.id }) { outgoing[i].acknowledged = true }
        } catch {
            if (error as? EvError)?.isRefusal != true,
               await reconcileInput(item) { return }
            if let i = outgoing.firstIndex(where: { $0.id == item.id }) {
                // a steer whose turn ended is not queued by itself: the refusal
                // speaks for the journal that answered, which may not be the
                // one steered. the person queues it, from Edit when refused.
                let missed = (error as? EvError)?.missedSteerTurn == true
                outgoing[i].failure = missed ? Self.missedTurn : ErrorText(error)?.summary ?? error.localizedDescription
                // only the server's own refusal, with no doubtful attempt
                // before it, says nothing was recorded. a gateway's error
                // or a lost connection leaves delivery unknown.
                let refused = (error as? EvError)?.isRefusal == true
                outgoing[i].uncertain = outgoing[i].uncertain || !refused
                outgoing[i].rejected = refused && !outgoing[i].uncertain
            }
        }
    }
}

private extension SessionModel {
    /// The call that runs now, in words, when the newest record is one.
    var runningTool: String? {
        guard transcript.runningTurn != nil, case let .tool(tool)? = transcript.items.last?.kind,
              tool.isRunning, !tool.isBackground, !tool.awaitsDecision
        else { return nil }
        let shown = ToolPresentation(tool)
        return shown.subject.isEmpty ? shown.verb : "\(shown.verb) \(shown.subject)"
    }
}

extension SessionModel {
    /// Starts a follower, and names it. Its stream replays what the feed
    /// missed while nobody followed, so the feed is not caught up, though
    /// the follower before left it so: the records that come are held
    /// until the replay is in and become rows once, not once each. The
    /// rows shown and the messages on their way stay as they are.
    func beginFollowing() -> Int {
        follower += 1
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
        caughtUp = false
    }

    /// Folds one element of the event stream into the session.
    func receive(_ element: EvClient.StreamElement) {
        switch element {
        case .connected:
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
            connection = .reconnecting
            caughtUp = false
            capabilityGeneration += 1
            supportsSessionInputs = nil
        case let .named(named):
            if lineage != named { caughtUp = false }
            lineage = named // another life: the held draft and its banner go now (#1718).
            updatePlanningReceipt()
            if draftLineage.map({ $0 != named }) == true {
                (questionDraft, draftLineage) = (nil, nil)
            }
        case .reset:
            inputLifeGeneration += 1
            let held = holdForReplay()
            (transcript, lineage, spoken) = (Transcript(), nil, LiveRoom.Tail()) // its captions too (#1562).
            // the log starts over, and may lack what the last replay recorded: those sends stay until it does.
            recorded = []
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
            // nothing follows the session any more.
            connection = .failed(ErrorText(e) ?? "The session's stream ended.")
            caughtUp = false
        }
    }

    /// Whether the failed turn `turn` can be tried again: it is the
    /// failure the session stopped at, the feed is caught up with the
    /// server, and nothing is on its way or waiting, from here or from
    /// another client. A plan handed over whose answer is not in yet is
    /// on its way too: it may already have started the work.
    func canTryAgain(_ turn: String) -> Bool {
        caughtUp && state.failedLast == turn && outgoing.isEmpty && handoff?.isPending != true
    }

    /// Asks for the failed turn again, if that still holds when tapped:
    /// the feed may have moved on, or gone stale, since the button drew.
    func tryAgain(_ turn: String) {
        guard canTryAgain(turn), transcript.failedLast == turn else { return }
        send("Try again.", mode: .queue, captureSelection: false)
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

    /// Drops a message the server refused, handing it back whole, text
    /// and attachments, for editing. One whose delivery is unknown stays:
    /// edited and sent anew it could arrive twice, once under each id.
    func takeBack(_ item: Outgoing, forEditing: Bool = true) -> Outgoing? {
        guard let i = outgoing.firstIndex(where: { $0.id == item.id }), outgoing[i].rejected,
              !forEditing || outgoing[i].planRevision == nil else { return nil }
        return outgoing.remove(at: i)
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

    /// Moves the session to another provider, model or effort: it takes
    /// effect with the next turn. A provider that stopped serving is the
    /// usual reason, so the session's own page has to be able to do it.
    func change(provider: String? = nil, model: String? = nil, effort: String? = nil) async {
        do {
            let incarnation = try setupIncarnation()
            try await submit(.changeSettings(provider: provider, model: model, effort: effort, expectedIncarnation: incarnation))
            guard inputAvailable(incarnation) else {
                throw EvError(status: 0, code: "incarnation_unavailable", message: "The session changed.")
            }
            error = nil
            // the change is in; reading it back is another matter. a read
            // that fails keeps the entry the page already has.
            await refreshInfo()
        } catch {
            self.error = ErrorText(error)?.of("Could not change the model")
        }
    }

    /// The send of `id`, or of what took its place, failed.
    func failed(_ id: String) -> Bool {
        outgoing.contains { $0.id == id && $0.failure != nil }
    }
}

/// The handoff of a reviewed plan: here, beside the state it keeps.
extension SessionModel {
    /// Accepts the plan as read; how it went is in `handoff`. While an
    /// earlier handoff is unresolved, that one is sent again in its place.
    func accept(plan file: FileContent) async {
        guard handoff?.phase != .sending else { return } // one request at a time.
        let incarnation: String
        do { incarnation = try setupIncarnation() } catch { self.error = ErrorText(error); return }
        if let pending = handoff, pending.isPending, pending.expectedIncarnation == nil {
            self.error = ErrorText(summary: "The original session identity is unavailable. Review the plan again.")
            return
        }
        let attempt = PlanHandoff.attempt(
            after: handoff, version: file.version, content: file.content, expectedIncarnation: incarnation,
            requiresIncarnation: true
        )
        handoff = attempt
        guard inputAvailable(attempt.expectedIncarnation) else {
            handoff?.answered(attempt.id, error: EvError(status: 0, code: "incarnation_unavailable", message: "The original session is unavailable."))
            return
        }
        if attempt.uncertain, let found = await inputRecorded(attempt.id, incarnation: attempt.expectedIncarnation) {
            handoff?.observed(attempt.id, status: found.status)
            return
        }
        guard inputAvailable(attempt.expectedIncarnation) else {
            handoff?.answered(attempt.id, error: EvError(status: 0, code: "incarnation_unavailable", message: "The original session is unavailable."))
            return
        }
        do {
            try await submitWithoutClaim(attempt.command)
            guard inputAvailable(attempt.expectedIncarnation) else {
                handoff?.answered(attempt.id, error: EvError(status: 502, code: "invalid_result", message: "The session changed."))
                return
            }
            handoff?.answered(attempt.id)
        } catch {
            if (error as? EvError)?.isRefusal != true,
               let found = await inputRecorded(attempt.id, incarnation: attempt.expectedIncarnation)
            {
                handoff?.observed(attempt.id, status: found.status)
            } else {
                handoff?.answered(attempt.id, error: error)
            }
        }
    }
}
