import Foundation

/// A place in a long session to jump to (#1423): a message the person
/// sent, a plan accepted, or a part of the goal finished. Read from the
/// rows already folded, by their stable row ids: read only, no history
/// scan of its own, nothing asked of the server.
public struct Landmark: Identifiable, Equatable, Sendable {
    public enum Kind: Sendable {
        case message, plan, milestone
    }

    /// The row's id, which a jump scrolls to.
    public let id: String
    public let kind: Kind
    /// The first line of what it says.
    public let title: String

    public static func of(_ rows: [FeedItem]) -> [Landmark] {
        rows.compactMap { row in
            switch row.kind {
            case let .user(user):
                guard case .delivered = user.state, !user.input.compact else { return nil }
                return mark(row.id, user.input.accepted == nil ? .message : .plan, user.input.text)
            case let .milestone(text):
                return mark(row.id, .milestone, text)
            default:
                return nil
            }
        }
    }

    private static func mark(_ id: String, _ kind: Kind, _ text: String) -> Landmark? {
        let line = text.split(whereSeparator: \.isNewline)
            .first { !$0.allSatisfy(\.isWhitespace) }
            .map { $0.trimmingCharacters(in: .whitespaces) }
        return line.map { Landmark(id: id, kind: kind, title: $0) }
    }
}
