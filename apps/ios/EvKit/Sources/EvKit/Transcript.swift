import Foundation

/// The feed a session's events fold into, mirroring what
/// crates/ev-protocol/src/transcript.rs gives the desktop viewer, reduced
/// to what a phone shows.
public struct Transcript: Sendable {
    public private(set) var items: [FeedItem] = []
    /// The highest record seq folded in; the stream's resume cursor.
    public private(set) var cursor: UInt64 = 0
    public private(set) var runningTurn: String?
    public private(set) var activity = ""
    public private(set) var controller = ""
    public private(set) var pendingQuestion: Question?
    public private(set) var streamed = Streamed()
    public private(set) var cwd = ""
    /// The goal the session works toward, when it has one.
    public private(set) var goal: Goal?
    /// The plan the session keeps of its work, as it last wrote it.
    public private(set) var checklist: Checklist?
    private var checklistCall: String?
    /// What the goal has achieved so far, oldest first.
    public private(set) var milestones: [Milestone] = []
    /// Plan mode: whether it is on, and the plan presented for review.
    public private(set) var plan = PlanState()
    /// Plan mode is on: the model drafts a plan instead of changing code.
    public var planning: Bool {
        plan.enabled
    }

    /// A switch that takes effect when the running turn ends.
    public private(set) var planningPending: Bool?
    /// The mode selected for the next turn.
    public var planningSelected: Bool {
        planningPending ?? planning
    }

    /// The session's id, from its first record.
    public private(set) var session = ""
    /// Which life of that id the feed shows, from the same record; empty
    /// for an older session.
    public private(set) var incarnation = ""
    /// When the running turn started, for a live elapsed time.
    public private(set) var turnStartedAt: Date?
    private var editedPaths: Set<String> = []
    /// How many turns ended, however they ended.
    public private(set) var endedTurns = 0
    /// How many inputs are queued: taken by no turn and not withdrawn.
    /// Counted as records arrive, not by walking the feed.
    public private(set) var waiting = 0
    public private(set) var linked = LinkedChildren()

    private var toolIndex: [String: Int] = [:]
    private var approvalIndex: [String: Int] = [:]
    /// A preamble of this turn without calls, and its item: see `prose`.
    private var preamble: (text: String, item: Int)?
    private var inputIndex: [String: Int] = [:]
    private var questionIndex: [String: Int] = [:]
    /// Nonblocking question cards (#1890), folded beside the rest.
    public private(set) var cards = AsyncCards()
    /// Where each line of the open room is, by the name its server gave it.
    private var utterances: [String: Int] = [:]
    private var roomUtterances: [LiveRoom.LineKey: Int] = [:]
    private var roomEnds: [LiveRoom.Identity: UInt64] = [:]
    /// When the latest live room opened.
    private var roomOpened: Date?
    /// Sequence of the latest named voice line or room end folded into the thread.
    public private(set) var latestNamedVoice: UInt64 = 0

    public init() {}

    /// The turn that failed, when the session stopped at it: nothing
    /// came after it, and nothing runs. It can be tried again.
    public var failedLast: String? {
        // an input still waiting, from this device or another, is the try
        // already asked for: another prompt would only queue behind it.
        guard runningTurn == nil, waiting == 0, case let .turnEnd(summary)? = items.last?.kind,
              summary.end.status == "error" else { return nil }
        return summary.end.id
    }

    public var isRunning: Bool {
        runningTurn != nil
    }

    /// Inputs that wait in the queue.
    public var queued: [Input] {
        items.compactMap {
            if case let .user(u) = $0.kind, case .queued = u.state {
                return u.input
            }
            return nil
        }
    }

    /// What folding an event in changed, for whoever shows the feed: the
    /// rows are projected again, and the streamed text decoded again, only
    /// for an event that changed them.
    public struct Change: OptionSet, Sendable {
        public let rawValue: Int
        public init(rawValue: Int) {
            self.rawValue = rawValue
        }

        /// An item was added, edited, or removed.
        public static let rows = Change(rawValue: 1)
        /// The text the model streams.
        public static let text = Change(rawValue: 2)
    }

    /// The first index the last event added, edited, or removed, or nil
    /// if no item changed. A removal at the end can leave this index
    /// equal to `items.count`. Earlier items are unchanged.
    public private(set) var touched: Int?

    private mutating func touch(_ index: Int) {
        touched = min(touched ?? index, index)
    }

    @discardableResult
    public mutating func apply(_ e: Event) -> Change {
        touched = nil
        if e.seq > 0 {
            // a replay after a reconnect can repeat records we hold.
            guard e.seq > cursor else { return [] }
            cursor = e.seq
        }
        var change: Change = streamed.apply(e) ? .text : []
        fold(e)
        let moved = cards.fold(e, into: &items)
        (touched, waiting) = ([touched, moved.touched].compactMap(\.self).min(), waiting + moved.queued)
        // every change of an item goes through `touch`: a record that made
        // none, as a child's relayed message, leaves the rows as they are.
        if touched != nil {
            change.insert(.rows)
        }
        return change
    }

    private mutating func fold(_ e: Event) {
        switch e.payload {
        case let .session(s): (cwd, session, incarnation) = (s.cwd, s.id, s.incarnation)
        case let .input(input): queue(e, input)
        case let .discard(d): discard(d)
        case let .turnStart(t):
            (runningTurn, preamble) = (t.id, nil)
            turnStartedAt = e.date
            editedPaths = []
        case let .reasoning(r):
            let summary = r.feedSummary
            // timing alone is useful when the wait was noticeable.
            if r.durationMs >= 3000 || summary != nil {
                append(
                    e,
                    id: "reasoning-\(e.seq)",
                    .thinking(ThinkingItem(seconds: Double(r.durationMs) / 1000, summary: summary))
                )
            }
        case let .message(m): message(e, m)
        case let .approval(a): asked(e, a)
        case let .decision(d): decide(d)
        case let .question(q): ask(e, q)
        case let .answer(a): answer(a)
        case let .turnEnd(t): endTurn(e, t)
        case let .live(l): (activity, controller) = (l.status.activity, l.controller)
        case let .status(s): activity = s.activity
        case let .control(c): controller = c.client
        case let .voice(v): voice(e, v)
        case let .goal(change): updateGoal(e, change)
        case let .planning(p):
            if isRunning {
                planningPending = p.enabled == planning ? nil : p.enabled
            } else if p.enabled != planning {
                setPlanning(p.enabled)
            }
        case let .fileEdit(edit):
            // the draft was saved by hand: what was presented is not it.
            if edit.path.hasSuffix(PlanState.draft(of: session)) {
                plan.proposal = nil
            }
        case let .delegation(record): linked.apply(record, seq: e.seq)
        case .settings, .text, .ping, .other, .asyncQuestion: break
        }
    }

    private mutating func updateGoal(_ e: Event, _ change: GoalChange) {
        if change.action == "set" {
            startGoal()
        }
        goal = Goal(set: change) ?? goal?.applying(change)
        if change.action == "milestone", !change.reason.isEmpty {
            milestones.append(Milestone(seq: e.seq, text: change.reason, time: e.time))
            // a goal that never ends keeps the recent ones at hand; the
            // goal itself counts them all.
            if milestones.count > Milestone.kept {
                milestones.removeFirst(milestones.count - Milestone.kept)
            }
            append(e, id: "milestone-\(e.seq)", .milestone(change.reason))
        }
    }

    private mutating func setPlanning(_ enabled: Bool) {
        plan = PlanState()
        plan.enabled = enabled
    }

    /// A new goal starts without the steps and milestones of what came
    /// before, whether it was set or an accepted plan became it.
    private mutating func startGoal() {
        checklist = nil
        checklistCall = nil
        milestones = []
    }

    /// The name of an open room's line in the thread, and of a closed one's.
    public static let room = (opened: "Live voice", closed: "Live voice ended")

    /// Whether a notice marks where a live room opens or closes.
    public static func marksRoom(_ notice: String) -> Bool {
        notice == room.opened || notice.hasPrefix(room.closed)
    }

    private mutating func queue(_ e: Event, _ input: Input) {
        if let accepted = input.accepted {
            // the plan was accepted: plan mode ends. As in the server's
            // fold, the plan is the goal only when the handoff says so and
            // the mode was on; a plain handoff leaves the goal there was.
            if plan.enabled, accepted.goal {
                startGoal()
                goal = Goal(plan: accepted.content, id: input.id)
            }
            plan = PlanState()
        } else if !input.compact {
            // a new message reopens the discussion: nothing stands presented.
            plan.proposal = nil
        }
        let item = FeedItem(
            id: "input-\(input.id)", seq: e.seq, time: e.time, kind: .user(UserItem(input: input, state: .queued))
        )
        // a request spoken in a room is journaled right after the line as
        // it was said, and names no line: the record that directly
        // precedes it with the same words is that line, shown once. with
        // anything between them both stay, rather than guess by words.
        if input.from == "voice", case let .spoken(said)? = items.last?.kind, said.mine, said.text == input.text {
            inputIndex[input.id] = items.count - 1
            touch(items.count - 1)
            items[items.count - 1] = item
            waiting += 1
            return
        }
        // queued until a user message delivers it or a discard drops it,
        // even when no turn runs: two inputs can arrive before one does.
        inputIndex[input.id] = items.count
        touch(items.count)
        items.append(item)
        waiting += 1
    }

    private mutating func discard(_ d: Discard) {
        if let i = inputIndex[d.input], case var .user(u) = items[i].kind {
            if case .queued = u.state {
                waiting -= 1
            }
            u.state = .discarded(d.reason)
            touch(i)
            items[i].kind = .user(u)
        }
    }

    /// Notes an old log's approval on the call it was about. One relayed
    /// for a subagent's call belongs to the child's feed.
    private mutating func asked(_ e: Event, _ a: Approval) {
        guard a.delegation.isEmpty else { return }
        if let index = toolIndex[a.callID] {
            approvalIndex[a.id] = index
            updateTool(a.callID) { $0.approval = a.id }
        } else {
            // Nested code-mode calls aren't folded as tool rows. An approval
            // alone is not evidence that the call ever started or finished.
            var tool = ToolItem(call: ToolCall(id: a.callID, name: a.tool))
            tool.approval = a.id
            tool.approvalEffect = a.effect
            tool.interrupted = true
            toolIndex[a.callID] = items.count
            approvalIndex[a.id] = items.count
            append(e, id: "call-\(a.callID)", .tool(tool))
        }
    }

    private mutating func decide(_ d: Decision) {
        if let i = approvalIndex.removeValue(forKey: d.approval), case var .tool(tool) = items[i].kind {
            tool.approved = d.approved
            touch(i)
            items[i].kind = .tool(tool)
        }
    }

    private mutating func ask(_ e: Event, _ q: Question) {
        pendingQuestion = q
        questionIndex[q.id] = items.count
        append(e, id: "question-\(q.id)", .question(QuestionItem(question: q)))
    }

    private mutating func answer(_ a: Answer) {
        if pendingQuestion?.id == a.question {
            pendingQuestion = nil
        }
        if let i = questionIndex[a.question], case var .question(q) = items[i].kind {
            q.answer = a
            touch(i)
            items[i].kind = .question(q)
        }
    }

    private mutating func endTurn(_ e: Event, _ t: TurnEnd) {
        if t.status != "done" {
            plan.proposal = nil
        } else if t.id == runningTurn, let call = checklistCall, let index = toolIndex[call],
                  case let .tool(tool) = items[index].kind, !tool.failed, !tool.interrupted, !tool.skipped,
                  tool.result != nil, var finished = checklist
        {
            for index in finished.steps.indices where finished.steps[index].status == .working {
                finished.steps[index].status = .done
            }
            checklist = finished
            updateTool(call) { $0.recordedChecklist = finished }
        }
        checklistCall = nil
        plan.calls.removeAll()
        (runningTurn, preamble) = (nil, nil)
        if let enabled = planningPending {
            setPlanning(enabled)
            planningPending = nil
        }
        endedTurns += 1
        pendingQuestion = nil
        activity = ""
        let seconds = zip(turnStartedAt, e.date).map { $1.timeIntervalSince($0) }
        let summary = TurnSummary(end: t, seconds: seconds, editedFiles: editedPaths.count, answer: lastProse())
        append(e, id: "end-\(e.seq)", .turnEnd(summary))
        turnStartedAt = nil
    }

    /// The last prose since the turn before ended: an earlier turn's
    /// answer is not this turn's.
    private func lastProse() -> String? {
        for item in items.reversed() {
            switch item.kind {
            case let .assistant(text) where !item.isPreamble: return text
            case .turnEnd: return nil
            default: break
            }
        }
        return nil
    }
}

extension Transcript {
    private mutating func message(_ e: Event, _ m: Message) {
        // records relayed from a child session belong to the child's feed.
        guard m.delegation.isEmpty else { return }
        switch m.role {
        case "user":
            // what follows answers this message: not the line before it.
            preamble = nil
            if let i = inputIndex[m.input], case var .user(u) = items[i].kind {
                if case .queued = u.state {
                    waiting -= 1
                }
                u.state = .delivered
                u.messageSeq = e.seq
                touch(i)
                items[i].kind = .user(u)
            }
        case "assistant":
            let label = prose(e, m)
            if plan.enabled {
                plan.calls.formUnion(m.toolCalls.lazy.filter { $0.name == "present_plan" }.map(\.id))
            }
            record(e, calls: m.toolCalls, label: label)
        case "tool":
            // count an edit on the server's evidence that it happened, not
            // on the request, which may fail or be denied.
            if !m.editedPath.isEmpty, !m.failed, !m.interrupted, !m.skipped {
                editedPaths.insert(m.editedPath)
            }
            // the plan was presented: the result of a `present_plan` call
            // made in plan mode, with nothing waiting in the queue.
            if plan.enabled, plan.calls.contains(m.toolCallID), !m.proposal.isEmpty,
               !m.failed, !m.skipped, !m.interrupted
            {
                plan.proposal = m.proposal
            }
            if !m.failed, !m.interrupted, !m.skipped,
               let index = toolIndex[m.toolCallID], case let .tool(tool) = items[index].kind,
               tool.call.name == "plan", let written = m.recordedPlan ?? Checklist(tool.call.arguments)
            {
                checklist = written
                checklistCall = runningTurn == nil ? nil : m.toolCallID
            }
            updateTool(m.toolCallID) {
                $0.recordedChecklist = m.recordedPlan
                $0.result = m.text
                $0.recorded = m.shell
                $0.child = m.subagentChild
                $0.failed = m.failed
                $0.interrupted = m.interrupted
                $0.skipped = m.skipped
            }
        default:
            break
        }
    }

    private mutating func updateTool(_ callID: String, _ change: (inout ToolItem) -> Void) {
        if let i = toolIndex[callID], case var .tool(tool) = items[i].kind {
            change(&tool)
            touch(i)
            items[i].kind = .tool(tool)
        }
    }

    private mutating func append(_ e: Event, id: String, _ kind: FeedItem.Kind) {
        touch(items.count)
        items.append(FeedItem(id: id, seq: e.seq, time: e.time, kind: kind))
    }
}

/// What a live room adds to the feed.
public extension Transcript {
    /// A snapshot can carry the index alongside its rows without copying
    /// the journal or scanning the history for each caption update.
    var voiceKeys: Dictionary<LiveRoom.LineKey, Int>.Keys {
        roomUtterances.keys
    }

    var endedVoiceRooms: Dictionary<LiveRoom.Identity, UInt64>.Keys {
        roomEnds.keys
    }

    /// The server drains pending writes before recording the room end.
    /// A preview still waiting at that point has no more rows to wait for.
    func settles(_ key: LiveRoom.LineKey, through published: UInt64) -> Bool {
        if let end = roomEnds[key.room], end <= published {
            return true
        }
        return records(key, through: published)
    }

    /// Whether the named line's row was installed by this publication.
    func records(_ key: LiveRoom.LineKey, through published: UInt64) -> Bool {
        guard let row = roomUtterances[key] else { return false }
        return items[row].seq <= published
    }

    private mutating func voice(_ e: Event, _ v: Voice) {
        let text = v.text.trimmingCharacters(in: .whitespacesAndNewlines)
        switch v.action {
        case "start":
            // a line's name is its room's: another room starts over. each
            // room shows, as the journal has it: nothing says that one
            // which follows an ended one is the same room come back.
            utterances = [:]
            roomOpened = e.date
            append(e, id: "voice-\(e.seq)", .notice(Self.room.opened))
        case "end":
            if let room = v.room {
                roomEnds[room] = e.seq
                latestNamedVoice = e.seq
            }
            // a room where nothing was said or done is no part of the thread.
            if case .notice(Self.room.opened)? = items.last?.kind {
                items.removeLast()
                touch(items.count)
                return
            }
            let lasted = zip(roomOpened, e.date).map { " · " + ThinkingLabel.duration($1.timeIntervalSince($0)) }
            append(e, id: "voice-\(e.seq)", .notice(Self.room.closed + (lasted ?? "")))
        case "utterance" where !text.isEmpty:
            let line = SpokenItem(mine: v.role == "user", text: text)
            // the same line again is a correction of it, where it stands.
            let key = v.lineKey
            let prior: Int? = if let key {
                roomUtterances[key]
            } else {
                v.room == nil ? utterances[v.utterance] : nil
            }
            if let i = prior {
                // one the thread took as a request keeps the words it took.
                if case .spoken = items[i].kind {
                    touch(i)
                    items[i].kind = .spoken(line)
                }
                return
            }
            if let key {
                roomUtterances[key] = items.count
                latestNamedVoice = e.seq
            } else if v.room == nil, !v.utterance.isEmpty {
                utterances[v.utterance] = items.count
            }
            append(e, id: "voice-\(e.seq)", .spoken(line))
        default:
            break
        }
    }
}

extension Transcript {
    /// Adds an assistant message's prose; returns its calls' label. A preamble
    /// without calls labels the turn's next calls, past reasoning; anything
    /// else lets it go, and it stays prose. Without one, nothing is scanned.
    private mutating func prose(_ e: Event, _ m: Message) -> String? {
        let text = m.text.trimmingCharacters(in: .whitespacesAndNewlines)
        let isPreamble = m.phase == "commentary" && !m.interrupted && !text.isEmpty
        if !text.isEmpty {
            append(e, id: "msg-\(e.seq)", .assistant(m.text))
        }
        guard isPreamble || preamble != nil else { return nil }
        let earlier = preamble
        preamble = nil
        let calls = m.toolCalls.contains { $0.name != "ask" && $0.name != AsyncQuestionRecord.tool }
        if isPreamble { // one with only a question is about that question.
            if calls {
                items[items.count - 1].isPreamble = true
            } else if m.toolCalls.isEmpty {
                preamble = (text, items.count - 1)
            }
            return calls ? text : nil
        }
        guard calls, let earlier else { return nil }
        touch(earlier.item)
        items[earlier.item].isPreamble = true
        return earlier.text
    }

    /// Adds a message's calls, the first of them showing their label.
    private mutating func record(_ e: Event, calls: [ToolCall], label: String?) {
        var lead = label
        // a question record shows an `ask` or `ask_async` call better.
        for call in calls where call.name != "ask" && call.name != AsyncQuestionRecord.tool {
            toolIndex[call.id] = items.count
            append(e, id: "call-\(call.id)", .tool(ToolItem(call: call, preamble: label, leads: lead.take() != nil)))
        }
    }
}

/// Both values, or nil when either is missing.
func zip<A, B>(_ a: A?, _ b: B?) -> (A, B)? {
    guard let a, let b else { return nil }
    return (a, b)
}
