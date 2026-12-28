import Foundation

/// One row of the session feed.
public struct FeedItem: Identifiable, Sendable {
    /// Stable across updates: the record's seq, or the call or input id.
    public var id: String
    public var seq: UInt64
    public var time: String
    public var kind: Kind
    /// Prose shown as the label of the run after it: see `ToolItem.preamble`.
    public var isPreamble = false

    public init(id: String, seq: UInt64, time: String, kind: Kind, isPreamble: Bool = false) {
        (self.id, self.seq, self.time, self.kind, self.isPreamble) = (id, seq, time, kind, isPreamble)
    }

    public enum Kind: Sendable {
        case user(UserItem)
        case assistant(String)
        case tool(ToolItem)
        case question(QuestionItem)
        /// A nonblocking question's card: the turn did not wait for it.
        case asyncQuestion(AsyncQuestionItem)
        case turnEnd(TurnSummary)
        case notice(String)
        /// A part of the session's goal was finished: what, in the
        /// working model's words.
        case milestone(String)
        /// A line said in a live voice room.
        case spoken(SpokenItem)
        /// How long the model thought before a request's output, and what.
        case thinking(ThinkingItem)
    }
}

/// A line of a live voice room: part of the thread, said rather than
/// written.
public struct SpokenItem: Sendable {
    /// Said by the person; otherwise by the voice.
    public var mine: Bool
    public var text: String

    public init(mine: Bool, text: String) {
        self.mine = mine
        self.text = text
    }
}

public struct UserItem: Sendable {
    public var input: Input
    public var state: State
    /// The record that delivered it to a turn: where a fork taken from
    /// this message is cut. Nil until it is delivered.
    public var messageSeq: UInt64?

    public init(input: Input, state: State, messageSeq: UInt64? = nil) {
        (self.input, self.state, self.messageSeq) = (input, state, messageSeq)
    }

    public enum State: Sendable {
        /// Waits in the queue for the running turn to end.
        case queued
        case delivered
        case discarded(String)
    }
}

/// How a turn ended and what it did, for the line under it.
public struct TurnSummary: Sendable {
    public var end: TurnEnd
    /// From its start to its end, when both records carry a time.
    public var seconds: Double?
    /// Distinct files that its write and edit calls named.
    public var editedFiles: Int
    /// What the turn said at its end: its last prose, nil when it wrote
    /// none.
    public var answer: String?
}

public struct ToolItem: Sendable {
    public var call: ToolCall
    var finishedChecklist: Checklist?

    public var checklist: Checklist? {
        guard call.name == "plan" else { return nil }
        return finishedChecklist ?? Checklist(call.arguments)
    }

    public init(call: ToolCall, preamble: String? = nil, leads: Bool = false) {
        (self.call, self.preamble, self.leads) = (call, preamble, leads)
    }

    /// What the model meant this call's run for (docs/tools.md, "Tool-run
    /// labels"): intent, never the outcome. Nil from a server with no phase.
    public var preamble: String?
    /// The first call `preamble` labels, which shows it: see `intent`.
    public var leads = false
    public var result: String?
    public var failed = false
    public var interrupted = false
    public var skipped = false
    /// The approval an old log holds for this call, by its id.
    public var approval: String?
    /// A historical approval whose original call was not folded.
    var approvalEffect: String?
    /// The decision on `approval`; nil when the log has none.
    public var approved: Bool?
    /// How a shell call went, as the server recorded it with the result.
    public var recorded: ToolStatus?
    /// The child session a subagent call was about, as the server recorded
    /// it with the result; empty until then, and for any other call.
    public var child = ""

    /// Its approval was denied or never given, so the call did not run.
    public var refused: Bool {
        approval != nil && approved != true
    }

    public var isRunning: Bool {
        result == nil && !interrupted && !skipped && !refused
    }
}

public struct QuestionItem: Sendable {
    public var question: Question
    public var answer: Answer?
}
