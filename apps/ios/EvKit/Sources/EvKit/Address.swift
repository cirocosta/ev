import Foundation

/// What a person types for a machine, as the addresses worth trying.
///
/// On a tailnet a machine's name is enough: an ev server listens on its
/// Tailscale address on the first free port from 7448 to 7457 and asks its
/// own devices for no token. So a bare name, such as `xps`, is every one
/// of those ports; an address that names a port is that one alone.
public enum Address {
    /// The ports an ev server takes on a tailnet, in the order it tries them.
    public static let ports = 7448 ... 7457

    /// The addresses to try for `typed`, the likeliest first; empty when
    /// it is no address at all.
    public static func candidates(_ typed: String) -> [URL] {
        var raw = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !raw.isEmpty else { return [] }
        if !raw.contains("://") {
            raw = "http://" + raw
        }
        guard var parts = URLComponents(string: raw), let host = parts.host, !host.isEmpty else { return [] }
        // a port, or a path, was named: that is the address.
        if parts.port != nil || !parts.path.isEmpty && parts.path != "/" {
            return parts.url.map { [$0] } ?? []
        }
        // https names its own port; only a plain name is a search.
        guard parts.scheme == "http" else { return parts.url.map { [$0] } ?? [] }
        return ports.compactMap { port in
            parts.port = port
            return parts.url
        }
    }
}
