import Foundation

/// A place in a long session to jump to (#1423): a message the person
/// sent, a plan accepted, or a part of the goal finished. Read from the
/// rows already folded, by their stable row ids: read only, no history
/// scan of its own, nothing asked of the server.
public struct Landmark: Identifiable, Equatable, Sendable {
    public enum Kind: Sendable {
        case message, plan, milestone
    }

    /// The most characters of a title.
    public static let titleLimit = 160

    /// The row's id, which a jump scrolls to.
    public let id: String
    public let kind: Kind
    /// The first line of what it says.
    public let title: String

    /// One pass over `rows`, which may be lazy: the caller need not
    /// gather them first, and a worker can run it off the main actor.
    public static func of(_ rows: some Sequence<FeedItem>) -> [Landmark] {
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
        title(of: text).map { Landmark(id: id, kind: kind, title: $0) }
    }

    /// The first nonblank line of `text`, at most `titleLimit` characters
    /// of it: a long pasted prompt is read no further than that.
    static func title(of text: String) -> String? {
        var title = ""
        var count = 0
        for character in text {
            if character.isNewline {
                if count > 0 {
                    break
                }
                title = ""
                continue
            }
            if count == 0, character.isWhitespace {
                continue
            }
            title.append(character)
            count += 1
            if count == titleLimit {
                break
            }
        }
        let trimmed = title.trimmingCharacters(in: .whitespaces)
        return trimmed.isEmpty ? nil : trimmed
    }
}
