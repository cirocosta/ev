import Foundation

/// Where a link into the app leads, as the Home Screen widget's parts do:
/// `ev://new`, `ev://new?speak=1`, `ev://new?live=1`, `ev://sessions`;
/// and to one session, as an alert does: `ev://session?machine=…&id=…`,
/// with `&question=…` or `&approval=…` for what it waits on. A pairing
/// link (`ev://connect…`) is not one of these; see `Pairing`.
public enum Launch: Equatable, Sendable {
    /// The page that starts a session, and how it opens.
    case new(Opening)
    case sessions
    case session(SessionLink)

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
        case "session":
            guard let session = SessionLink(link: link) else { return nil }
            self = .session(session)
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
        case .session: self
        }
    }
}

/// One session of one machine, and what it waited on when the link was
/// made. The question or approval is named by its id: a link made for one
/// that has since been answered leads to the session and says so, and
/// never to the one that replaced it.
public struct SessionLink: Hashable, Sendable {
    /// The machine's address, as the app keeps it.
    public var server: URL
    public var id: String
    public var ask: Ask?

    public enum Ask: Hashable, Sendable {
        case question(String)
        case approval(String)
    }

    public init(server: URL, id: String, ask: Ask? = nil) {
        self.server = server
        self.id = id
        self.ask = ask
    }

    init?(link: URL) {
        let items = URLComponents(url: link, resolvingAgainstBaseURL: false)?.queryItems ?? []
        let item = { (name: String) in items.first { $0.name == name }?.value.flatMap { $0.isEmpty ? nil : $0 } }
        guard let machine = item("machine"), let server = URL(string: machine), let id = item("id") else {
            return nil
        }
        self.init(
            server: server, id: id,
            ask: item("question").map(Ask.question) ?? item("approval").map(Ask.approval)
        )
    }

    /// The `ev://session` link that leads here.
    public var link: URL {
        // the address may hold a fragment of its own: each value is
        // escaped whole, `&`, `=`, `#` and `+` too.
        var allowed = CharacterSet.urlQueryAllowed
        allowed.remove(charactersIn: "&=#+")
        let escape = { (value: String) in value.addingPercentEncoding(withAllowedCharacters: allowed) ?? value }
        var pairs = [("machine", server.absoluteString), ("id", id)]
        switch ask {
        case let .question(id): pairs.append(("question", id))
        case let .approval(id): pairs.append(("approval", id))
        case nil: break
        }
        var components = URLComponents()
        components.scheme = "ev"
        components.host = "session"
        components.percentEncodedQuery = pairs.map { "\($0)=\(escape($1))" }.joined(separator: "&")
        return components.url!
    }
}
