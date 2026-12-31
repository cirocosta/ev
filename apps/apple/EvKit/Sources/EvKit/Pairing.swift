import Foundation

/// A machine to connect to, as a link: `ev://connect?url=<address>&token=<token>`.
/// A server shows it as a QR code; the phone's camera, or the app's own
/// scanner, reads it, so no address or token is typed. It carries what the
/// connect page asks for and nothing more: whoever can read the code can
/// reach the server, as whoever is told the token can.
public struct Pairing: Equatable, Identifiable, Sendable {
    public var url: URL
    public var token: String

    public var id: String {
        url.absoluteString + "#" + token
    }

    public init(url: URL, token: String) {
        self.url = url
        self.token = token
    }

    /// Reads a pairing link; nil for anything else, and for an address
    /// that is not an http or https URL with a host.
    public init?(link: URL) {
        guard link.scheme == "ev", link.host == "connect",
              let items = URLComponents(url: link, resolvingAgainstBaseURL: false)?.queryItems,
              let raw = items.first(where: { $0.name == "url" })?.value,
              let url = URL(string: raw), let scheme = url.scheme, ["http", "https"].contains(scheme),
              url.host?.isEmpty == false
        else { return nil }
        self.url = url
        token = items.first { $0.name == "token" }?.value ?? ""
    }

    /// The link for this pairing, as a server prints it.
    public var link: URL? {
        var parts = URLComponents()
        parts.scheme = "ev"
        parts.host = "connect"
        parts.queryItems = [URLQueryItem(name: "url", value: url.absoluteString)]
            + (token.isEmpty ? [] : [URLQueryItem(name: "token", value: token)])
        return parts.url
    }
}
