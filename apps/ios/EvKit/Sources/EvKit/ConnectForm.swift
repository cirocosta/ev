import Foundation

/// What the connect page sends where. What is typed is read as `Address`
/// reads it: a bare name is searched for, with no token, and an address
/// is connected to, with the token. A pairing code chooses one machine
/// instead: it is connected to exactly as the code gives it, for as long
/// as the field shows its address.
public struct ConnectForm: Equatable, Sendable {
    public enum Target: Equatable, Sendable {
        /// One address, and the token that goes to it.
        case exact(URL, token: String)
        /// A bare name: these addresses are asked, with no token.
        case search([URL])
    }

    public var address = ""
    public var token = ""
    /// The machine a pairing code chose.
    private var chosen: URL?

    public init() {}

    /// Fills the fields from a pairing code: its address, exactly, and
    /// its token.
    public mutating func take(_ pairing: Pairing) {
        chosen = pairing.url
        address = pairing.url.absoluteString
        token = pairing.token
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
