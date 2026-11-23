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

    /// The same destination with no request to listen. A tap that leads
    /// to setup first is answered much later, when the first machine is
    /// added: the page it asked for still opens then, but the microphone
    /// waits for a tap made in front of it.
    public var withoutCapture: Launch {
        switch self {
        case .new: .new(speaking: false)
        case .sessions: .sessions
        }
    }
}
