/// What a session answered to one input: the last prose of the turn the
/// input was delivered to, once that turn has ended well.
public enum InputReply: Equatable, Sendable {
    /// Not delivered yet, or its turn still runs.
    case pending
    /// Its turn ended with nothing to say: it was interrupted or failed,
    /// wrote no prose, or the input was withdrawn.
    case none
    case text(String)
}

public extension Transcript {
    /// The reply to input `id`. An input waits in the feed where it was
    /// recorded, which can be in the middle of an earlier turn, so the
    /// answer is read from where the feed stood when a turn took the input,
    /// never from what came before: an earlier turn's answer is not this
    /// input's.
    func reply(toInput id: String) -> InputReply {
        if let item = items.first(where: { $0.id == "input-\(id)" }), case let .user(user) = item.kind,
           case .discarded = user.state
        {
            return .none
        }
        guard let start = deliveredAt[id] else { return .pending }
        var prose: String?
        for item in items[start...] {
            switch item.kind {
            case let .assistant(text) where !item.isPreamble: prose = text
            case let .turnEnd(summary):
                return summary.end.status == "done" ? prose.map(InputReply.text) ?? .none : .none
            default: break
            }
        }
        return .pending
    }
}
