import Foundation

/// Where a link into the app leads, as the Home Screen widget's parts do:
/// `ev://new`, `ev://new?speak=1`, `ev://new?live=1`, `ev://sessions`. A
/// pairing link (`ev://connect…`) is not one of these; see `Pairing`.
public enum Launch: Equatable, Sendable {
    /// The page that starts a session, and how it opens.
    case new(Opening)
    case sessions

    /// What the page that starts a session does as it opens.
    public enum Opening: Equatable, Sendable {
        /// Waits for words to be typed.
        case typing
        /// Begins dictation into the field.
        case dictation
        /// Starts a session with no first message, and a live voice room
        /// in it.
        case live
    }

    public init?(link: URL) {
        guard link.scheme == "ev" else { return nil }
        switch link.host {
        case "new":
            let items = URLComponents(url: link, resolvingAgainstBaseURL: false)?.queryItems ?? []
            let asks = { (name: String) in items.contains { $0.name == name && $0.value == "1" } }
            // a link that asks for both means the conversation: a room
            // listens too, and dictation would fill a field it leaves.
            self = .new(asks("live") ? .live : asks("speak") ? .dictation : .typing)
        case "sessions":
            self = .sessions
        default:
            return nil
        }
    }

    /// The same destination with no request to listen. A tap that leads
    /// to setup first is answered much later, when the first machine is
    /// added: the page it asked for still opens then, but the microphone
    /// waits for a tap made in front of it, for dictation and for a live
    /// room alike.
    public var withoutCapture: Launch {
        switch self {
        case .new: .new(.typing)
        case .sessions: .sessions
        }
    }
}
