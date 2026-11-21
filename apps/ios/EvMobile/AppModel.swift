import EvKit
import Foundation
import Observation
import Security

/// The server the app talks to, remembered across launches: the address
/// in user defaults, the token in the keychain.
@MainActor @Observable
final class AppModel {
    private(set) var client: EvClient?
    private(set) var info: ServerInfo?

    init() {
        // for development: `SIMCTL_CHILD_EV_URL=... xcrun simctl launch ...`
        let env = ProcessInfo.processInfo.environment
        if let raw = env["EV_URL"], let url = URL(string: raw) {
            client = EvClient(endpoint: Endpoint(baseURL: url, token: env["EV_TOKEN"] ?? ""))
        } else if let saved = Self.loadEndpoint() {
            client = EvClient(endpoint: saved)
        }
    }

    var endpoint: Endpoint? {
        client?.endpoint
    }

    /// Checks that the server answers and speaks our API, then keeps it.
    func connect(url: URL, token: String) async throws {
        let candidate = EvClient(endpoint: Endpoint(baseURL: url, token: token))
        let info = try await candidate.info()
        _ = try await candidate.sessions()
        try Self.save(candidate.endpoint)
        self.info = info
        client = candidate
    }

    func refreshInfo() async {
        info = try? await client?.info()
    }

    func disconnect() {
        try? Self.save(nil)
        client = nil
        info = nil
    }

    // MARK: persistence

    private static let urlKey = "server.url"
    private static let service = "dev.cirocosta.ev.mobile"

    private static func loadEndpoint() -> Endpoint? {
        guard let raw = UserDefaults.standard.string(forKey: urlKey), let url = URL(string: raw) else { return nil }
        return Endpoint(baseURL: url, token: Keychain.read(service: service, account: raw) ?? "")
    }

    /// Stores the new pairing before forgetting the old one: if the
    /// token cannot be written, the working pairing stays as it was.
    private static func save(_ endpoint: Endpoint?) throws {
        let old = UserDefaults.standard.string(forKey: urlKey)
        guard let endpoint else {
            if let old {
                Keychain.delete(service: service, account: old)
            }
            UserDefaults.standard.removeObject(forKey: urlKey)
            return
        }
        let raw = endpoint.baseURL.absoluteString
        if endpoint.token.isEmpty {
            Keychain.delete(service: service, account: raw)
        } else {
            try Keychain.write(endpoint.token, service: service, account: raw)
        }
        UserDefaults.standard.set(raw, forKey: urlKey)
        if let old, old != raw {
            Keychain.delete(service: service, account: old)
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
