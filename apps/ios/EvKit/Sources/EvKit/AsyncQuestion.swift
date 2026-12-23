import Foundation

// nonblocking questions (#1890), mirroring
// crates/ev-protocol/src/async_question.rs and docs/http-api-routes.md#nonblocking-session-questions.
// the model posts a card with `ask_async` and keeps working; a person
// replies later, from the card, under an operation id of their own.

/// One `question.async` record: a card posted, an operation on it, or
/// an untaken reply set aside by the owner's recovery.
public enum AsyncQuestionRecord: Decodable, Sendable {
    public static let event = "question.async"
    /// The tool that posts a card: its call is shown as the card, not as
    /// a tool row.
    public static let tool = "ask_async"

    case posted(AsyncPost)
    case operation(AsyncOperation)
    case interrupted(input: String, reason: String)

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "posted": self = try .posted(AsyncPost(from: decoder))
        case "operation": self = try .operation(AsyncOperation(from: decoder))
        case "interrupted": self = .interrupted(input: c.lenient(.input, ""), reason: c.lenient(.reason, ""))
        case let kind:
            throw DecodingError.dataCorruptedError(forKey: .kind, in: c, debugDescription: "unknown kind \(kind)")
        }
    }

    enum CodingKeys: String, CodingKey { case kind, input, reason }
}

/// A posted card: its questions, and the turn and call that asked.
public struct AsyncPost: Decodable, Hashable, Sendable {
    public var id: String
    public var turn: String
    public var callID: String
    public var questions: [Query]

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        turn = c.lenient(.turn, "")
        callID = c.lenient(.callID, "")
        questions = c.lenient(.questions, [])
    }

    enum CodingKeys: String, CodingKey {
        case id, turn, questions
        case callID = "call_id"
    }
}

/// What a person asks of a card. The owner refuses unknown fields, so
/// each case encodes exactly its own.
public enum AsyncAction: Codable, Hashable, Sendable {
    /// One reply per question: option indexes or words, never both.
    case reply([Reply])
    /// Queues the saved answer again, after the owner set aside the
    /// attempt `interruptedInput` names.
    case resume(interruptedInput: String)
    case close

    /// The last part of the route.
    public var name: String {
        switch self {
        case .reply: "reply"
        case .resume: "resume"
        case .close: "close"
        }
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .action) {
        case "reply": self = .reply(c.lenient(.answers, []))
        case "resume": self = .resume(interruptedInput: c.lenient(.interruptedInput, ""))
        case "close": self = .close
        case let action:
            throw DecodingError.dataCorruptedError(forKey: .action, in: c, debugDescription: "unknown \(action)")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(name, forKey: .action)
        switch self {
        case let .reply(answers): try c.encode(answers, forKey: .answers)
        case let .resume(input): try c.encode(input, forKey: .interruptedInput)
        case .close: break
        }
    }

    enum CodingKeys: String, CodingKey {
        case action, answers
        case interruptedInput = "interrupted_input"
    }
}

/// An operation recorded on a card. `input` is the user input a Reply
/// or Resume queued; a Close has none.
public struct AsyncOperation: Decodable, Sendable {
    public var question: String
    public var operationID: String
    public var action: AsyncAction
    public var input: String
    public let origin: String?

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        question = c.lenient(.question, "")
        operationID = c.lenient(.operationID, "")
        action = try c.decode(AsyncAction.self, forKey: .action)
        input = c.lenient(.input, "")
        origin = c.lenient(.origin, nil)
    }

    enum CodingKeys: String, CodingKey {
        case question, action, input, origin
        case operationID = "operation_id"
    }
}

/// Which card a delivered user message answered, and the Reply's
/// operation id.
public struct AsyncCorrelation: Decodable, Hashable, Sendable {
    public var question: String
    public var answer: String
}

/// Names the card on the owner that posted it, to be sent back verbatim:
/// owner identity, full session id, durable journal lineage and question.
public struct AsyncTarget: Codable, Hashable, Sendable {
    public struct Owner: Codable, Hashable, Sendable {
        public var serverID: String
        public var accountID: String

        enum CodingKeys: String, CodingKey {
            case serverID = "server_id"
            case accountID = "account_id"
        }
    }

    public var owner: Owner
    public var session: String
    public var lineage: String
    public var question: String
}

/// The body of `POST /v1/sessions/{s}/questions/{q}/{action}`. Kept whole
/// on disk before it is sent: a lost reply is recovered by sending these
/// same bytes again.
public struct AsyncRequest: Codable, Hashable, Sendable {
    public var target: AsyncTarget
    public var operationID: String
    public var action: AsyncAction
    /// Takes control with this action alone, if the owner admits it.
    public var takeControl: Bool

    public init(target: AsyncTarget, operationID: String, action: AsyncAction, takeControl: Bool = false) {
        self.target = target
        self.operationID = operationID
        self.action = action
        self.takeControl = takeControl
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        target = try c.decode(AsyncTarget.self, forKey: .target)
        operationID = try c.decode(String.self, forKey: .operationID)
        action = try c.decode(AsyncAction.self, forKey: .action)
        takeControl = c.lenient(.takeControl, false)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(target, forKey: .target)
        try c.encode(operationID, forKey: .operationID)
        try c.encode(action, forKey: .action)
        try c.encodeIfTrue(takeControl, forKey: .takeControl)
    }

    enum CodingKeys: String, CodingKey {
        case target, action
        case operationID = "operation_id"
        case takeControl = "take_control"
    }
}

/// The owner's receipt: the journal record that admitted the operation,
/// returned unchanged for a retry of the same one.
public struct AsyncReceipt: Decodable, Hashable, Sendable {
    public var seq: UInt64
    public var question: String
    public var operationID: String
    public var input: String?

    enum CodingKeys: String, CodingKey {
        case seq, question, input
        case operationID = "operation_id"
    }
}

/// Where a card stands, as the journal says.
public enum AsyncStatus: String, Decodable, Sendable {
    case open
    /// Accepted once; the running turn takes it at its next step.
    case replyQueued = "reply_queued"
    /// Taken into a turn as a user message: not proof a provider saw it.
    case journaled
    /// The owner set an untaken reply aside while it recovered.
    case deliveryInterrupted = "delivery_interrupted"
    case closed

    /// Waits for the person: to be answered, or resumed.
    public var needsReply: Bool {
        self == .open || self == .deliveryInterrupted
    }
}

/// `GET /v1/sessions/{s}/questions[/{q}]`: a card and its target.
public struct AsyncQuestionDetail: Decodable, Sendable {
    public var target: AsyncTarget
    public var card: Card

    public struct Card: Decodable, Sendable {
        public var seq: UInt64
        public var post: AsyncPost
        public var status: AsyncStatus
        public var answers: [Reply]?
        public var attempt: String?
        public var deliveryUncertain: Bool

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            seq = c.lenient(.seq, 0)
            post = try c.decode(AsyncPost.self, forKey: .post)
            status = try c.decode(AsyncStatus.self, forKey: .status)
            answers = c.lenient(.answers, nil)
            attempt = c.lenient(.attempt, nil)
            deliveryUncertain = c.lenient(.deliveryUncertain, false)
        }

        enum CodingKeys: String, CodingKey {
            case seq, post, status, answers, attempt
            case deliveryUncertain = "delivery_uncertain"
        }
    }
}

/// A card in the feed, folded from the journal: the replay alone brings
/// it back after a reconnect or a relaunch.
public struct AsyncQuestionItem: Sendable {
    public var post: AsyncPost
    public var status: AsyncStatus = .open
    /// The answer the owner accepted, once a Reply was.
    public var answers: [Reply]?
    public var fromAssistant = false
    /// The latest queued input carrying the answer: what Resume names.
    public var attempt: String?
    /// Taken by a turn that then ended without success: not resumable.
    public var deliveryUncertain = false

    public init(post: AsyncPost) {
        self.post = post
    }
}

/// The feed's cards, folded as the owner folds them
/// (crates/ev-protocol/src/state/async_questions.rs): kept as records
/// arrive, never by a walk of the feed.
public struct AsyncCards: Sendable {
    /// The cards that wait for the person, to answer or resume, in the
    /// order they were posted.
    public private(set) var waiting: [String] = []
    /// Each card's item, by question id.
    private var index: [String: Int] = [:]
    /// The queued inputs that carry a card's answer, to their card.
    private var attempts: [String: String] = [:]
    /// The cards whose answers the running turn took, until it ends.
    private var taken: [String] = []

    public init() {}

    /// What folding a record did to the feed: the items it changed, and
    /// how the count of queued inputs moved.
    struct Moved {
        /// The first item it changed.
        var touched: Int?
        var queued = 0
    }

    /// The feed item id of a card, to scroll to it.
    public static func itemID(_ question: String) -> String {
        "async-\(question)"
    }

    public func card(_ id: String, in items: [FeedItem]) -> AsyncQuestionItem? {
        guard let i = index[id], case let .asyncQuestion(card) = items[i].kind else { return nil }
        return card
    }

    /// Folds the part of a record that moves a card: its own records, and
    /// the user message, discard, turn end or close that settle an answer.
    mutating func fold(_ e: Event, into items: inout [FeedItem]) -> Moved {
        switch e.payload {
        case let .asyncQuestion(record): apply(record, e, to: &items)
        case let .message(m) where m.role == "user" && m.delegation.isEmpty: taken(m.input, in: &items)
        case let .discard(d): discarded(d.input, in: &items)
        case let .turnEnd(t): turnEnded(done: t.status == "done", in: &items)
        case .other where e.type == "close": closeAll(in: &items)
        default: Moved()
        }
    }

    private mutating func apply(_ record: AsyncQuestionRecord, _ e: Event, to items: inout [FeedItem]) -> Moved {
        var moved = Moved()
        switch record {
        case let .posted(post):
            guard index[post.id] == nil else { break }
            index[post.id] = items.count
            moved.touched = items.count
            let item = AsyncQuestionItem(post: post)
            items.append(FeedItem(id: Self.itemID(post.id), seq: e.seq, time: e.time, kind: .asyncQuestion(item)))
            mark(post.id, .open)
        case let .operation(op) where op.input.isEmpty:
            update(op.question, &items, &moved) { $0.status = .closed }
        case let .operation(op):
            guard index[op.question] != nil else { break }
            // the answer is an input of its own: it waits until the
            // running turn takes it, or starts one.
            attempts[op.input] = op.question
            moved.queued += 1
            update(op.question, &items, &moved) {
                if case let .reply(answers) = op.action {
                    $0.answers = answers
                    $0.fromAssistant = op.origin != nil
                }
                $0.attempt = op.input
                $0.status = .replyQueued
            }
        case let .interrupted(input, _):
            guard let question = attempts.removeValue(forKey: input) else { break }
            moved.queued -= 1
            update(question, &items, &moved) { $0.status = .deliveryInterrupted }
        }
        return moved
    }

    /// A user message took `input` into a turn.
    private mutating func taken(_ input: String, in items: inout [FeedItem]) -> Moved {
        var moved = Moved()
        guard let question = attempts.removeValue(forKey: input) else { return moved }
        moved.queued -= 1
        taken.append(question)
        update(question, &items, &moved) { $0.status = .journaled }
        return moved
    }

    /// A queued answer was let go: the card takes no more.
    private mutating func discarded(_ input: String, in items: inout [FeedItem]) -> Moved {
        var moved = Moved()
        guard let question = attempts.removeValue(forKey: input) else { return moved }
        moved.queued -= 1
        update(question, &items, &moved) { $0.status = .closed }
        return moved
    }

    /// A turn that took an answer and failed leaves its delivery uncertain.
    private mutating func turnEnded(done: Bool, in items: inout [FeedItem]) -> Moved {
        var moved = Moved()
        if !done {
            for question in taken {
                update(question, &items, &moved) { $0.deliveryUncertain = true }
            }
        }
        taken.removeAll(keepingCapacity: true)
        return moved
    }

    /// The session closed: no card can queue anything more.
    private mutating func closeAll(in items: inout [FeedItem]) -> Moved {
        var moved = Moved()
        for question in Set(attempts.values).union(waiting) {
            update(question, &items, &moved) { $0.status = .closed }
        }
        return moved
    }

    private mutating func update(
        _ id: String, _ items: inout [FeedItem], _ moved: inout Moved, _ change: (inout AsyncQuestionItem) -> Void
    ) {
        guard let i = index[id], case var .asyncQuestion(card) = items[i].kind else { return }
        change(&card)
        items[i].kind = .asyncQuestion(card)
        moved.touched = min(moved.touched ?? i, i)
        mark(id, card.status)
    }

    private mutating func mark(_ id: String, _ status: AsyncStatus) {
        let at = waiting.firstIndex(of: id)
        if status.needsReply, at == nil {
            // in posting order, which the items' order is.
            let place = index[id] ?? .max
            waiting.insert(id, at: waiting.firstIndex { (index[$0] ?? .max) > place } ?? waiting.count)
        } else if !status.needsReply, let at {
            waiting.remove(at: at)
        }
    }
}

public extension Reply {
    /// The owner takes words or options for each question, not both:
    /// chosen options win, otherwise the trimmed words.
    static func async(chosen: Set<Int>, note: String) -> Reply {
        chosen.isEmpty ? Reply(chosen: [], note: note) : Reply(options: chosen.sorted())
    }
}

public extension Query {
    /// A reply as words: the chosen titles, or the person's own text.
    func describe(_ reply: Reply) -> String {
        let titles = reply.options.compactMap { $0 < options.count ? options[$0].title : nil }
        return (titles + (reply.text.isEmpty ? [] : [reply.text])).joined(separator: ", ")
    }
}

public extension EvClient {
    /// `GET /v1/sessions/{id}/questions`: up to eight outstanding cards.
    func questions(_ session: String) async throws -> [AsyncQuestionDetail] {
        try await send(request("/v1/sessions/\(session)/questions"), as: [AsyncQuestionDetail].self)
    }

    /// `GET /v1/sessions/{id}/questions/{q}`, answered or closed too.
    func question(_ session: String, id: String) async throws -> AsyncQuestionDetail {
        try await send(request("/v1/sessions/\(session)/questions/\(id)"), as: AsyncQuestionDetail.self)
    }

    /// Sends one operation. The same request again returns the first
    /// receipt, even after the card moved on, and adds nothing.
    func questionOperation(_ r: AsyncRequest) async throws -> AsyncReceipt {
        let path = "/v1/sessions/\(r.target.session)/questions/\(r.target.question)/\(r.action.name)"
        let body = try JSONEncoder().encode(r)
        let receipt = try await send(request(path, method: "POST", body: body), as: AsyncReceipt.self)
        guard receipt.operationID == r.operationID, receipt.question == r.target.question else {
            throw EvError(status: 502, code: "invalid_result", message: "The server answered for another operation")
        }
        return receipt
    }
}
