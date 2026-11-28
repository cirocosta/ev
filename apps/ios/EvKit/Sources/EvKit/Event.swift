import Foundation

// wire types of the session event stream, mirroring
// crates/ev-protocol/src/event.rs. the server leaves out fields that hold
// their default value and adds fields over time, so every field decodes
// leniently: absent or malformed reads as the default.

extension KeyedDecodingContainer {
    func lenient<T: Decodable>(_ key: Key, _ fallback: T) -> T {
        (try? decodeIfPresent(T.self, forKey: key)) ?? fallback
    }
}

/// One line of `GET /v1/sessions/{id}/events`: a durable record when
/// `seq` is nonzero, a transient frame otherwise.
public struct Event: Decodable, Sendable {
    public var seq: UInt64
    public var time: String
    public var type: String
    public var payload: Payload

    public enum Payload: Sendable {
        case session(SessionStart)
        case input(Input)
        case discard(Discard)
        case turnStart(TurnStart)
        case reasoning(Reasoning)
        case message(Message)
        case approval(Approval)
        case decision(Decision)
        case question(Question)
        case answer(Answer)
        case turnEnd(TurnEnd)
        case settings(SettingsChange)
        case text(TextDelta)
        case live(Live)
        case status(Status)
        case control(Control)
        case voice(Voice)
        case goal(GoalChange)
        case planning(Planning)
        case fileEdit(FileEdit)
        case asyncQuestion(AsyncQuestionRecord)
        case ping
        case other
    }

    private struct AnyKey: CodingKey {
        var stringValue: String
        var intValue: Int? {
            nil
        }

        init(_ s: String) {
            stringValue = s
        }

        init?(stringValue: String) {
            self.stringValue = stringValue
        }

        init?(intValue _: Int) {
            nil
        }
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: AnyKey.self)
        seq = c.lenient(AnyKey("seq"), 0)
        time = c.lenient(AnyKey("time"), "")
        let kind = try c.decode(String.self, forKey: AnyKey("type"))
        type = kind
        func decode<T: Decodable>(_: T.Type, key: String? = nil) -> T? {
            try? c.decodeIfPresent(T.self, forKey: AnyKey(key ?? kind))
        }
        let decoded: Payload? = switch kind {
        case "session": decode(SessionStart.self).map(Payload.session)
        case "input": decode(Input.self).map(Payload.input)
        case "discard": decode(Discard.self).map(Payload.discard)
        case "turn.start": decode(TurnStart.self, key: "turn_start").map(Payload.turnStart)
        case "reasoning": decode(Reasoning.self).map(Payload.reasoning)
        case "message": decode(Message.self).map(Payload.message)
        case "approval": decode(Approval.self).map(Payload.approval)
        case "decision": decode(Decision.self).map(Payload.decision)
        case "question": decode(Question.self).map(Payload.question)
        case "answer": decode(Answer.self).map(Payload.answer)
        case "turn.end": decode(TurnEnd.self, key: "turn_end").map(Payload.turnEnd)
        case "settings": decode(SettingsChange.self).map(Payload.settings)
        case "text": decode(TextDelta.self).map(Payload.text)
        case "live": decode(Live.self).map(Payload.live)
        case "status": decode(Status.self).map(Payload.status)
        case "control": decode(Control.self).map(Payload.control)
        case "voice": decode(Voice.self).map(Payload.voice)
        case "goal": decode(GoalChange.self).map(Payload.goal)
        case "planning": decode(Planning.self).map(Payload.planning)
        case "file.edit": decode(FileEdit.self, key: "file_edit").map(Payload.fileEdit)
        case AsyncQuestionRecord.event: decode(AsyncQuestionRecord.self, key: "async_question")
            .map(Payload.asyncQuestion)
        case "ping": .ping
        default: nil
        }
        payload = decoded ?? .other
    }

    public var date: Date? {
        EvTime.parse(time)
    }
}

public struct SessionStart: Decodable, Sendable {
    public var id: String
    public var cwd: String
    /// Which life of the id this journal is: empty for an older session.
    public var incarnation: String
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(.id, "")
        cwd = c.lenient(.cwd, "")
        incarnation = c.lenient(.incarnation, "")
    }

    enum CodingKeys: String, CodingKey { case id, cwd, incarnation }
}

public struct Attachment: Codable, Hashable, Sendable {
    public var ref: String
    public var name: String
    public var mime: String
    public var size: UInt64
    public var width: Int
    public var height: Int

    public init(ref: String, name: String = "", mime: String = "", size: UInt64 = 0, width: Int = 0, height: Int = 0) {
        self.ref = ref
        self.name = name
        self.mime = mime
        self.size = size
        self.width = width
        self.height = height
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        ref = c.lenient(.ref, "")
        name = c.lenient(.name, "")
        mime = c.lenient(.mime, "")
        size = c.lenient(.size, 0)
        width = c.lenient(.width, 0)
        height = c.lenient(.height, 0)
    }

    enum CodingKeys: String, CodingKey { case ref, name, mime, size, width, height }
}

public struct Input: Decodable, Sendable {
    public var id: String
    public var text: String
    public var mode: String
    public var attachments: [Attachment]
    /// Who wrote the text when a person did not, such as `parent` or `goal`.
    public var from: String
    /// The plan this input accepts, when it is the one that starts a
    /// presented plan's implementation.
    public var accepted: Accepted?
    /// The new persistent turn limit on a Goal continuation input.
    public var goalExtension: GoalExtensionRecord?
    /// Written by the server to compact the conversation, not by anyone.
    public var compact: Bool

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(.id, "")
        text = c.lenient(.text, "")
        mode = c.lenient(.mode, "")
        attachments = c.lenient(.attachments, [])
        from = c.lenient(.from, "")
        compact = c.lenient(.compact, false)
        accepted = (try? c.decodeIfPresent(Accepted.self, forKey: .implementation))
        goalExtension = c.lenient(.goalExtension, nil)
        // a request spoken in a live room: the server wraps its text for
        // the model, and keeps the words the person said beside it. The
        // thread shows those words.
        if let voice = try? c.decodeIfPresent(Spoken.self, forKey: .voice) {
            from = from.isEmpty ? "voice" : from
            text = voice.human?.isEmpty == false ? voice.human ?? text : text
        }
    }

    private struct Spoken: Decodable {
        var human: String?
    }

    /// An accepted plan: its text, and whether the handoff made it the
    /// session's goal. The server omits a false `goal`, and older journals
    /// have none.
    public struct Accepted: Decodable, Sendable {
        public var content: String
        public var goal: Bool

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            content = c.lenient(.content, "")
            goal = c.lenient(.goal, false)
        }

        enum CodingKeys: String, CodingKey { case content, goal }
    }

    public struct GoalExtensionRecord: Decodable, Sendable {
        public let turnLimit: Int
        enum CodingKeys: String, CodingKey { case turnLimit = "turn_limit" }
    }

    enum CodingKeys: String, CodingKey {
        case id, text, mode, attachments, from, voice, compact, implementation
        case goalExtension = "goal_extension"
    }
}

/// What a live voice room left in the session: that it opened or closed,
/// or a line said in it by the person or by the voice.
public struct Voice: Decodable, Sendable {
    public var action: String
    public var role: String
    public var text: String
    /// Names the line within its room, from servers that say: a later
    /// record with the same one corrects the line. Empty otherwise.
    public var utterance: String
    public var room: LiveRoom.Identity?

    var lineKey: LiveRoom.LineKey? {
        guard let room, !utterance.isEmpty else { return nil }
        return LiveRoom.LineKey(room: room, id: utterance)
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        action = c.lenient(.action, "")
        role = c.lenient(.role, "")
        text = c.lenient(.text, "")
        utterance = c.lenient(.utterance, "")
        let name: String = c.lenient(.room, "")
        let generation: UInt64 = c.lenient(.generation, 0)
        room = name.isEmpty || generation == 0 ? nil : LiveRoom.Identity(room: name, generation: generation)
    }

    enum CodingKeys: String, CodingKey {
        case action, role, text, room, generation
        case utterance = "utterance_id"
    }
}

public struct Discard: Decodable, Sendable {
    public var input: String
    public var reason: String
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        input = c.lenient(.input, "")
        reason = c.lenient(.reason, "")
    }

    enum CodingKeys: String, CodingKey { case input, reason }
}

public struct TurnStart: Decodable, Sendable {
    public var id: String
    public var notice: String
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(.id, "")
        notice = c.lenient(.notice, "")
    }

    enum CodingKeys: String, CodingKey { case id, notice }
}

public struct ToolCall: Decodable, Hashable, Sendable {
    public var id: String
    public var name: String
    public var arguments: JSONValue
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(.id, "")
        name = c.lenient(.name, "")
        arguments = c.lenient(.arguments, .null)
    }

    enum CodingKeys: String, CodingKey { case id, name, arguments }
}

public struct Message: Decodable, Sendable {
    public var role: String
    /// The provider's phase of an assistant message, such as `commentary`
    /// for a line before tool calls; empty when none was recorded.
    public var phase: String
    public var text: String
    public var toolCalls: [ToolCall]
    public var toolCallID: String
    public var input: String
    public var failed: Bool
    public var interrupted: Bool
    public var skipped: Bool
    public var attachments: [Attachment]
    /// Set on a user message that delivered peer mail rather than a
    /// person's request.
    public var mail: String
    /// The child session a delegated message belongs to; empty for the
    /// session's own.
    public var delegation: String
    /// The file a tool result edited, from servers that record facts.
    public var editedPath: String
    /// The saved revision of the plan a `present_plan` result presented
    /// for review; empty on any other message.
    public var proposal: String
    /// How a shell call went, as the server recorded it with the result;
    /// nil on any other message, and from a server that records none.
    public var shell: ToolStatus?
    /// The child a subagent call scheduled, waited for or stopped, as the
    /// server recorded it; empty on any other message.
    public var subagentChild: String

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        role = c.lenient(.role, "")
        phase = c.lenient(.phase, "")
        text = c.lenient(.text, "")
        toolCalls = c.lenient(.toolCalls, [])
        toolCallID = c.lenient(.toolCallID, "")
        input = c.lenient(.input, "")
        failed = c.lenient(.failed, false)
        interrupted = c.lenient(.interrupted, false)
        skipped = c.lenient(.skipped, false)
        attachments = c.lenient(.attachments, [])
        mail = c.lenient(.mail, "")
        delegation = c.lenient(.delegation, "")
        let facts = c.lenient(.facts, Facts())
        editedPath = facts.edit?.path ?? ""
        proposal = facts.proposal?.version ?? ""
        shell = facts.shell
        subagentChild = facts.subagent?.child ?? ""
    }

    enum CodingKeys: String, CodingKey {
        case role, phase, text, input, failed, interrupted, skipped, attachments, mail, delegation, facts
        case toolCalls = "tool_calls"
        case toolCallID = "tool_call_id"
    }
}

public struct Approval: Decodable, Hashable, Sendable {
    public var id: String
    public var callID: String
    public var tool: String
    public var effect: String
    /// A person must decide even in full-access.
    public var required: Bool
    public var delegation: String

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(.id, "")
        callID = c.lenient(.callID, "")
        tool = c.lenient(.tool, "")
        effect = c.lenient(.effect, "")
        required = c.lenient(.required, false)
        delegation = c.lenient(.delegation, "")
    }

    enum CodingKeys: String, CodingKey {
        case id, tool, effect, required, delegation
        case callID = "call_id"
    }
}

public struct Decision: Decodable, Sendable {
    public var approval: String
    public var approved: Bool
    public var reason: String
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        approval = c.lenient(.approval, "")
        approved = c.lenient(.approved, false)
        reason = c.lenient(.reason, "")
    }

    enum CodingKeys: String, CodingKey { case approval, approved, reason }
}

public struct QueryOption: Decodable, Hashable, Sendable {
    public var title: String
    public var description: String
    /// A suggestion, never an implicit selection.
    public var recommended: Bool
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        title = c.lenient(.title, "")
        description = c.lenient(.description, "")
        recommended = c.lenient(.recommended, false)
    }

    enum CodingKeys: String, CodingKey { case title, description, recommended }
}

public struct Query: Decodable, Hashable, Sendable {
    public var question: String
    public var hint: String
    public var options: [QueryOption]
    public var multiple: Bool
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        question = c.lenient(.question, "")
        hint = c.lenient(.hint, "")
        options = c.lenient(.options, [])
        multiple = c.lenient(.multiple, false)
    }

    enum CodingKeys: String, CodingKey { case question, hint, options, multiple }
}

public struct Question: Decodable, Hashable, Sendable {
    public var id: String
    public var callID: String
    public var questions: [Query]
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(.id, "")
        callID = c.lenient(.callID, "")
        questions = c.lenient(.questions, [])
    }

    enum CodingKeys: String, CodingKey {
        case id, questions
        case callID = "call_id"
    }
}

/// One reply per query: chosen option indexes and the person's own words.
public struct Reply: Codable, Hashable, Sendable {
    public var options: [Int]
    public var text: String

    public init(options: [Int] = [], text: String = "") {
        self.options = options
        self.text = text
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        options = c.lenient(.options, [])
        text = c.lenient(.text, "")
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        if !options.isEmpty {
            try c.encode(options, forKey: .options)
        }
        if !text.isEmpty {
            try c.encode(text, forKey: .text)
        }
    }

    enum CodingKeys: String, CodingKey { case options, text }
}

public struct Answer: Decodable, Sendable {
    public var question: String
    /// Empty when the question was withdrawn.
    public var answers: [Reply]
    public var reason: String
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        question = c.lenient(.question, "")
        answers = c.lenient(.answers, [])
        reason = c.lenient(.reason, "")
    }

    enum CodingKeys: String, CodingKey { case question, answers, reason }
}

public struct Usage: Decodable, Hashable, Sendable {
    public var inputTokens: Int
    public var outputTokens: Int
    public var cachedInputTokens: Int
    public var reasoningTokens: Int
    public var costUSD: Double

    public init() {
        inputTokens = 0
        outputTokens = 0
        cachedInputTokens = 0
        reasoningTokens = 0
        costUSD = 0
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        inputTokens = c.lenient(.inputTokens, 0)
        outputTokens = c.lenient(.outputTokens, 0)
        cachedInputTokens = c.lenient(.cachedInputTokens, 0)
        reasoningTokens = c.lenient(.reasoningTokens, 0)
        costUSD = c.lenient(.costUSD, 0)
    }

    enum CodingKeys: String, CodingKey {
        case inputTokens = "input_tokens"
        case outputTokens = "output_tokens"
        case cachedInputTokens = "cached_input_tokens"
        case reasoningTokens = "reasoning_tokens"
        case costUSD = "cost_usd"
    }
}

public struct TurnEnd: Decodable, Sendable {
    public var id: String
    /// `done`, `interrupted`, or `error`.
    public var status: String
    public var error: String
    /// A repair the session waits for: `compaction` or `credentials`.
    public var reason: String
    public var usage: Usage
    /// The goal this turn worked toward, from servers that say; empty for
    /// a turn that was not goal work.
    public var goal: String

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(.id, "")
        status = c.lenient(.status, "")
        error = c.lenient(.error, "")
        reason = c.lenient(.reason, "")
        goal = c.lenient(.goal, "")
        usage = c.lenient(.usage, Usage())
    }

    enum CodingKeys: String, CodingKey { case id, status, error, reason, usage, goal }
}

public struct SettingsChange: Decodable, Sendable {
    public var provider: String
    public var model: String
    public var effort: String
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        provider = c.lenient(.provider, "")
        model = c.lenient(.model, "")
        effort = c.lenient(.effort, "")
    }

    enum CodingKeys: String, CodingKey { case provider, model, effort }
}

/// Continues the streamed text of turn `turn`: `delta` starts at UTF-8
/// byte `offset` of the current model call's text.
public struct TextDelta: Decodable, Sendable {
    public var turn: String
    public var offset: Int
    public var delta: String
    public init(turn: String, offset: Int, delta: String) {
        self.turn = turn
        self.offset = offset
        self.delta = delta
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        turn = c.lenient(.turn, "")
        offset = c.lenient(.offset, 0)
        delta = c.lenient(.delta, "")
    }

    enum CodingKeys: String, CodingKey { case turn, offset, delta }
}

public struct Status: Decodable, Sendable {
    /// What the running turn does now, such as `responding`.
    public var activity: String
    public init(activity: String = "") {
        self.activity = activity
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        activity = c.lenient(.activity, "")
    }

    enum CodingKeys: String, CodingKey { case activity }
}

/// Ends the replay with state no record holds, including the text the
/// current model call streamed so far.
public struct Live: Decodable, Sendable {
    public var status: Status
    public var controller: String
    public var text: String
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        status = c.lenient(.status, Status())
        controller = c.lenient(.controller, "")
        text = c.lenient(.text, "")
    }

    enum CodingKeys: String, CodingKey { case status, controller, text }
}

public struct Control: Decodable, Sendable {
    public var client: String
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        client = c.lenient(.client, "")
    }

    enum CodingKeys: String, CodingKey { case client }
}
