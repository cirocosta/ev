import Foundation

/// Where a link into the app leads, as the Home Screen widget's parts do:
/// `ev://new`, `ev://new?speak=1`, `ev://sessions`. A pairing link
/// (`ev://connect…`) is not one of these; see `Pairing`.
public enum Launch: Equatable, Sendable {
    /// The page that starts a session; `speaking` begins dictation there.
    case new(speaking: Bool)
    case sessions

    public init?(link: URL) {
        guard link.scheme == "ev" else { return nil }
        switch link.host {
        case "new":
            let items = URLComponents(url: link, resolvingAgainstBaseURL: false)?.queryItems ?? []
            self = .new(speaking: items.contains { $0.name == "speak" && $0.value == "1" })
        case "sessions":
            self = .sessions
        default:
            return nil
        }
    }
}
