import EvKit
import Foundation
import Observation
import Security

/// The servers the app talks to, remembered across launches: their
/// addresses in user defaults, their tokens in the keychain.
@MainActor @Observable
final class AppModel {
    private(set) var clients: [EvClient] = []

    init() {
        // for development: `SIMCTL_CHILD_EV_URL=url[,url] SIMCTL_CHILD_EV_TOKEN=token[,token]`.
        let env = ProcessInfo.processInfo.environment
        if let urls = env["EV_URL"] {
            let tokens = (env["EV_TOKEN"] ?? "").split(separator: ",", omittingEmptySubsequences: false)
                .map(String.init)
            clients = urls.split(separator: ",").enumerated().compactMap { i, raw in
                URL(string: String(raw)).map { EvClient(endpoint: Endpoint(
                    baseURL: $0,
                    token: i < tokens.count ? tokens[i] : ""
                )) }
            }
        } else {
            clients = Self.loadEndpoints().map { EvClient(endpoint: $0) }
        }
    }

    var endpoints: [Endpoint] {
        clients.map(\.endpoint)
    }

    /// Checks that the server answers and speaks our API, then keeps it.
    @discardableResult
    func add(url: URL, token: String) async throws -> ServerInfo {
        let candidate = EvClient(endpoint: Endpoint(baseURL: url, token: token))
        let info = try await candidate.info()
        _ = try await candidate.sessions()
        var next = endpoints.filter { $0.baseURL != url }
        next.append(candidate.endpoint)
        try Self.save(next, previous: endpoints)
        clients = clients.filter { $0.endpoint.baseURL != url } + [candidate]
        return info
    }

    func remove(_ url: URL) {
        let next = endpoints.filter { $0.baseURL != url }
        try? Self.save(next, previous: endpoints)
        clients.removeAll { $0.endpoint.baseURL == url }
    }

    // MARK: persistence

    private static let listKey = "servers"
    /// The single server of versions before several were supported.
    private static let legacyKey = "server.url"
    private static let service = "dev.cirocosta.ev.mobile"

    private static func loadEndpoints() -> [Endpoint] {
        var raws = UserDefaults.standard.stringArray(forKey: listKey) ?? []
        if raws.isEmpty, let legacy = UserDefaults.standard.string(forKey: legacyKey) {
            raws = [legacy]
            UserDefaults.standard.set(raws, forKey: listKey)
            UserDefaults.standard.removeObject(forKey: legacyKey)
        }
        return raws.compactMap { raw in
            URL(string: raw).map { Endpoint(baseURL: $0, token: Keychain.read(service: service, account: raw) ?? "") }
        }
    }

    /// Stores new tokens before the list that points at them, and forgets
    /// a removed server's token last: if a write fails, the servers that
    /// worked keep working.
    private static func save(_ endpoints: [Endpoint], previous: [Endpoint]) throws {
        for endpoint in endpoints {
            let raw = endpoint.baseURL.absoluteString
            if endpoint.token.isEmpty {
                Keychain.delete(service: service, account: raw)
            } else {
                try Keychain.write(endpoint.token, service: service, account: raw)
            }
        }
        UserDefaults.standard.set(endpoints.map(\.baseURL.absoluteString), forKey: listKey)
        let kept = Set(endpoints.map(\.baseURL))
        for gone in previous where !kept.contains(gone.baseURL) {
            Keychain.delete(service: service, account: gone.baseURL.absoluteString)
        }
    }
}

/// Generic passwords in the app's keychain.
enum Keychain {
    static func read(service: String, account: String) -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var item: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess,
              let data = item as? Data else { return nil }
        return String(data: data, encoding: .utf8)
    }

    struct WriteError: LocalizedError {
        var status: OSStatus
        var errorDescription: String? {
            "Could not save the token to the keychain (\(status))."
        }
    }

    /// Updates the item in place, or adds it when there is none.
    static func write(_ value: String, service: String, account: String) throws {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        let fields: [String: Any] = [
            kSecValueData as String: Data(value.utf8),
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlock,
        ]
        var status = SecItemUpdate(query as CFDictionary, fields as CFDictionary)
        if status == errSecItemNotFound {
            status = SecItemAdd(query.merging(fields) { $1 } as CFDictionary, nil)
        }
        guard status == errSecSuccess else { throw WriteError(status: status) }
    }

    static func delete(service: String, account: String) {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(query as CFDictionary)
    }
}
