import Foundation

/// What the connect page sends where. What is typed is read as `Address`
/// reads it: a bare name is searched for, with no token, and an address
/// is connected to, with the token. A pairing code, or a tap on a
/// machine that was found, chooses one machine instead: it is connected
/// to exactly as given, with its own credential, for as long as the field
/// shows its address.
public struct ConnectForm: Equatable, Sendable {
    public enum Target: Equatable, Sendable {
        /// One address, and the token that goes to it.
        case exact(URL, token: String)
        /// A bare name: these addresses are asked, with no token.
        case search([URL])
    }

    public var address = ""
    public var token = ""
    /// The machine a pairing code or a found offer chose.
    private var chosen: URL?

    public init() {}

    /// Fills the fields from a pairing code: its address, exactly, and
    /// its token.
    public mutating func take(_ pairing: Pairing) {
        chosen = pairing.url
        address = pairing.url.absoluteString
        token = pairing.token
    }

    /// Chooses a machine that was found. A token typed or scanned for
    /// another machine is not this one's: it is cleared, and a machine
    /// that asks for none gets none. Choosing the same machine that asks
    /// for one again keeps the token typed for it.
    public mutating func choose(_ url: URL, open: Bool) {
        if open || target?.url != url {
            token = ""
        }
        chosen = url
        address = url.absoluteString
    }

    /// What Connect does now; nil when the field holds no address.
    public var target: Target? {
        let entered = token.trimmingCharacters(in: .whitespacesAndNewlines)
        // an edit to the address is a new choice: the code's no longer holds.
        if let chosen, address == chosen.absoluteString {
            return .exact(chosen, token: entered)
        }
        let candidates = Address.candidates(address)
        guard let first = candidates.first else { return nil }
        return Discovery.isSearch(candidates) ? .search(candidates) : .exact(first, token: entered)
    }
}

extension ConnectForm.Target {
    /// The one address this connects to; nil for a search.
    var url: URL? {
        guard case let .exact(url, _) = self else { return nil }
        return url
    }
}
