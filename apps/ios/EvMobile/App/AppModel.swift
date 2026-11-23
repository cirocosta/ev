import EvKit
import Foundation
import Observation
import Security

/// The servers the app talks to, remembered across launches: their
/// addresses in user defaults, their tokens in the keychain.
@MainActor @Observable
final class AppModel {
    private(set) var clients: [EvClient] = []
    /// Where a link into the app leads, until the pages have gone there.
    var launch: Launch?
    /// A machine offered by a pairing link or code, until the connect
    /// page has taken it. Nothing is added without the person's tap.
    var pairing: Pairing?
    private let store: CredentialStore
    private let defaults: UserDefaults

    init(
        store: CredentialStore = Keychain(service: "dev.cirocosta.ev.mobile"),
        defaults: UserDefaults = .standard,
        environment env: [String: String] = ProcessInfo.processInfo.environment
    ) {
        self.store = store
        self.defaults = defaults
        // for development: `SIMCTL_CHILD_EV_URL=url[,url] SIMCTL_CHILD_EV_TOKEN=token[,token]`.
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
            clients = loadEndpoints().map { EvClient(endpoint: $0) }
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
        try keep(candidate.endpoint)
        return info
    }

    /// Adds the first of `candidates` that answers as an ev server: a
    /// machine's bare name is ten ports, tried at once (see `Address`).
    /// When none answers, the error is the first candidate's, which is the
    /// port a server takes unless it was taken.
    func add(candidates: [URL], token: String, within limit: Duration = .seconds(6)) async throws -> URL {
        guard let first = candidates.first else { throw URLError(.badURL) }
        if candidates.count == 1 {
            _ = try await add(url: first, token: token)
            return first
        }
        // a port answers as ev, asks for a token, or says nothing.
        enum Answer { case ev, wantsToken, none }
        let found = await withTaskGroup(of: (URL?, Answer).self) { group -> URL? in
            for url in candidates {
                group.addTask {
                    do {
                        _ = try await EvClient(endpoint: Endpoint(baseURL: url, token: token)).info()
                        return (url, .ev)
                    } catch let e as EvError where e.status == 401 {
                        return (url, .wantsToken)
                    } catch {
                        return (url, .none)
                    }
                }
            }
            // a port nothing listens on may never answer: not waited for.
            group.addTask {
                try? await Task.sleep(for: limit)
                return (nil, .none)
            }
            // a server that wants a token is the machine too: adding it
            // says so, where the first port would say nothing is there.
            var locked: URL?
            var answers = 0
            for await (url, answer) in group {
                answers += 1
                if answer == .ev {
                    group.cancelAll()
                    return url
                }
                if answer == .wantsToken, locked == nil {
                    locked = url
                }
                // the timer, or every port, has answered.
                if url == nil || answers == candidates.count {
                    break
                }
            }
            group.cancelAll()
            return locked
        }
        _ = try await add(url: found ?? first, token: token)
        return found ?? first
    }

    /// Stores one pairing, then shows it. Only this endpoint's credential
    /// is touched, and a failed write leaves the list as it was.
    func keep(_ endpoint: Endpoint) throws {
        let raw = endpoint.baseURL.absoluteString
        if endpoint.token.isEmpty {
            try store.delete(account: raw)
        } else {
            try store.write(endpoint.token, account: raw)
        }
        let rest = clients.filter { $0.endpoint.baseURL != endpoint.baseURL }
        defaults.set((rest.map(\.endpoint) + [endpoint]).map(\.baseURL.absoluteString), forKey: Self.listKey)
        clients = rest + [EvClient(endpoint: endpoint)]
    }

    /// Forgets one pairing. Its credential goes first, so a failure
    /// leaves the machine listed rather than listed with no token.
    func remove(_ url: URL) throws {
        try store.delete(account: url.absoluteString)
        let rest = clients.filter { $0.endpoint.baseURL != url }
        defaults.set(rest.map(\.endpoint.baseURL.absoluteString), forKey: Self.listKey)
        clients = rest
        // and what this device kept of its sessions.
        EventLog.standard?.forget(base: url)
    }

    // MARK: persistence

    private static let listKey = "servers"
    /// The single server of versions before several were supported.
    private static let legacyKey = "server.url"

    /// An unreadable credential loads as an empty token for this launch
    /// only: nothing is written back, so the stored one survives.
    private func loadEndpoints() -> [Endpoint] {
        var raws = defaults.stringArray(forKey: Self.listKey) ?? []
        if raws.isEmpty, let legacy = defaults.string(forKey: Self.legacyKey) {
            raws = [legacy]
            defaults.set(raws, forKey: Self.listKey)
            defaults.removeObject(forKey: Self.legacyKey)
        }
        return raws.compactMap { raw in
            URL(string: raw).map { Endpoint(baseURL: $0, token: (try? store.read(account: raw)) ?? "") }
        }
    }
}

/// Where pairing tokens live, one item per endpoint; production uses the
/// keychain, tests a dictionary.
@MainActor
protocol CredentialStore {
    /// Nil when there is no item; throws when there is one it cannot read.
    func read(account: String) throws -> String?
    func write(_ token: String, account: String) throws
    /// Succeeds when there was no item to delete.
    func delete(account: String) throws
}

/// Generic passwords in the app's keychain.
struct Keychain: CredentialStore {
    let service: String

    struct Failure: LocalizedError {
        var status: OSStatus
        var errorDescription: String? {
            "The keychain refused the token (\(status))."
        }
    }

    func read(account: String) throws -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        if status == errSecItemNotFound {
            return nil
        }
        guard status == errSecSuccess, let data = item as? Data, let token = String(data: data, encoding: .utf8)
        else { throw Failure(status: status) }
        return token
    }

    /// Updates the item in place, or adds it when there is none.
    func write(_ value: String, account: String) throws {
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
        guard status == errSecSuccess else { throw Failure(status: status) }
    }

    func delete(account: String) throws {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw Failure(status: status) }
    }
}
