import Foundation

/// What an ev server says of itself to a phone it knocks on over the
/// tailnet: one line of JSON, then the connection closes. A phone cannot
/// list the machines of its tailnet, but every server can list its
/// owner's phones, so the server comes to the phone.
///
/// Nothing in it is trusted as it stands. It names an address, and the
/// address must be the very machine that knocked; the phone then asks that
/// address what it is, as it would any address a person typed.
public struct Announcement: Decodable, Equatable, Sendable {
    /// The version of this line: 1.
    public var ev: Int
    /// The machine's name, as its owner knows it.
    public var name: String
    /// Where its server listens on the tailnet.
    public var address: String
    public var version: String

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        ev = try c.decode(Int.self, forKey: .ev)
        name = try c.decode(String.self, forKey: .name)
        address = try c.decode(String.self, forKey: .address)
        version = (try? c.decode(String.self, forKey: .version)) ?? ""
    }

    enum CodingKeys: String, CodingKey { case ev, name, address, version }

    /// The port a phone listens on while it looks for machines.
    public static let port: UInt16 = 7447
    /// The most of a line that is read: a line is a few dozen bytes.
    public static let limit = 1024

    /// The server's address, when `line` is an announcement and the address
    /// it names is the machine that sent it: plain HTTP to `sender`, on a
    /// port. A line that points anywhere else is someone trying to have
    /// the phone call a third machine, and is dropped.
    public static func offer(line: Data, from sender: String) -> (name: String, url: URL)? {
        guard line.count <= limit,
              let said = try? JSONDecoder().decode(Announcement.self, from: line), said.ev == 1,
              let url = URLComponents(string: said.address), url.scheme == "http", url.port != nil,
              let host = url.host, same(host, sender), let address = url.url
        else { return nil }
        let name = said.name.trimmingCharacters(in: .whitespacesAndNewlines)
        // a name is shown to a person: short, and of one line.
        guard !name.isEmpty, name.count <= 64, !name.contains(where: \.isNewline) else { return nil }
        return (name, address)
    }

    /// Whether two written addresses are one: brackets, a zone, case and
    /// an IPv4 address wrapped as IPv6 are how the same address differs
    /// between a URL and a socket.
    static func same(_ a: String, _ b: String) -> Bool {
        func bare(_ s: String) -> String {
            let inner = s.trimmingCharacters(in: CharacterSet(charactersIn: "[]"))
            let plain = String(inner.prefix { $0 != "%" }).lowercased()
            // a socket that takes both families reports an IPv4 caller
            // as an IPv6 address that wraps it.
            if plain.hasPrefix("::ffff:"), plain.dropFirst(7).contains(".") {
                return String(plain.dropFirst(7))
            }
            return plain
        }
        return bare(a) == bare(b)
    }
}
