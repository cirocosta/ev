import CryptoKit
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
    private(set) var launch: Launch?
    /// A machine offered by a pairing link or code, until the connect
    /// page has taken it. Nothing is added without the person's tap.
    var pairing: Pairing?
    /// The saved machines' tokens are still being read: there are
    /// machines, and they are not in `clients` yet. The first page waits
    /// rather than offer to pair a first machine.
    private(set) var restoring = false
    private let vault: Vault
    private let defaults: UserDefaults
    @ObservationIgnored private var restoration: Task<Void, Never>?
    /// Deletes what this device kept of a removed machine's sessions.
    private let purge: @Sendable (URL) async -> Void
    /// The purges still running, by address: a machine paired again at
    /// one is listed after it, or the purge would delete what the new
    /// pairing keeps, as their logs are named by the address.
    @ObservationIgnored private var purges: [URL: Task<Void, Never>] = [:]

    init(
        store: CredentialStore = Keychain(service: "dev.cirocosta.ev.mobile"),
        defaults: UserDefaults = .standard,
        environment env: [String: String] = ProcessInfo.processInfo.environment,
        purge: @escaping @Sendable (URL) async -> Void = { await EventLog.standard?.forget(base: $0) }
    ) {
        vault = Vault(store: store)
        self.defaults = defaults
        self.purge = purge
        // for development: `SIMCTL_CHILD_EV_URL=url[,url] SIMCTL_CHILD_EV_TOKEN=token[,token]`.
        if let urls = env["EV_URL"] {
            let tokens = (env["EV_TOKEN"] ?? "").split(separator: ",", omittingEmptySubsequences: false)
                .map(String.init)
            clients = urls.split(separator: ",").enumerated().compactMap { i, raw in
                URL(string: String(raw)).map {
                    let token = i < tokens.count ? tokens[i] : ""
                    // the same address and token from one launch to the next
                    // is the same pairing; another token is another.
                    return EvClient(endpoint: Endpoint(baseURL: $0, token: token, pairing: Self.devPairing($0, token)))
                }
            }
        } else {
            // the app is built before its first page: the keychain is
            // asked for each machine's token after this returns, so a slow
            // answer holds up no frame.
            let saved = savedAddresses()
            if !saved.isEmpty {
                restoring = true
                restoration = Task { await restore(saved) }
            }
        }
    }

    var endpoints: [Endpoint] {
        clients.map(\.endpoint)
    }

    /// Checks that the server at this exact address answers and speaks
    /// our API, then keeps it. The token goes to this address alone: a
    /// bare name is searched for first, without it (see `Discovery`).
    @discardableResult
    func add(url: URL, token: String) async throws -> ServerInfo {
        let candidate = EvClient(endpoint: Endpoint(baseURL: url, token: token))
        let info = try await candidate.info()
        _ = try await candidate.sessions()
        try await keep(candidate.endpoint)
        return info
    }

    /// Keeps where a link from the widget leads.
    func arrive(_ launch: Launch) {
        self.launch = launch
        settleLaunch()
    }

    /// With no machine, the pages are not up and setup comes first: the
    /// destination is kept for after it, without the request to listen,
    /// so that adding a machine never starts the microphone for a tap
    /// made before it. While the saved machines are read, whether there
    /// are any is not known: the launch waits as it came, and is settled
    /// once they are in.
    private func settleLaunch() {
        guard !restoring, clients.isEmpty else { return }
        launch = launch?.withoutCapture
    }

    /// The launch to act on, handed over once.
    func takeLaunch() -> Launch? {
        defer { launch = nil }
        return launch
    }

    /// Stores one pairing, then shows it. Only this endpoint's credential
    /// is touched, and a failed write leaves the list as it was. The page
    /// that asked may close while this waits: a pairing canceled before
    /// its write touches nothing, and one written is shown.
    func keep(_ endpoint: Endpoint) async throws {
        // the list this adds to is the saved one, once it is in.
        await restoration?.value
        try await vault.keep(endpoint.token, account: endpoint.baseURL.absoluteString)
        // a new pairing, even at an address paired before with the same
        // token or none: what the earlier one kept is not this one's.
        var endpoint = endpoint
        endpoint.pairing = UUID().uuidString
        setPairing(endpoint.pairing, for: endpoint.baseURL.absoluteString)
        // after the write: a removal at this address may have begun its
        // purge meanwhile.
        await purges[endpoint.baseURL]?.value
        // read after the waits: another pairing may have landed meanwhile.
        let rest = clients.filter { $0.endpoint.baseURL != endpoint.baseURL }
        defaults.set((rest.map(\.endpoint) + [endpoint]).map(\.baseURL.absoluteString), forKey: Self.listKey)
        clients = rest + [EvClient(endpoint: endpoint)]
    }

    /// Forgets one pairing. Its credential goes first, so a failure
    /// leaves the machine listed rather than listed with no token.
    func remove(_ url: URL) async throws {
        await restoration?.value
        try await vault.delete(account: url.absoluteString)
        let rest = clients.filter { $0.endpoint.baseURL != url }
        defaults.set(rest.map(\.endpoint.baseURL.absoluteString), forKey: Self.listKey)
        setPairing(nil, for: url.absoluteString)
        clients = rest
        // and what this device kept of its sessions, off the main actor.
        let purging = Task { [purge] in await purge(url) }
        purges[url] = purging
        await purging.value
        if purges[url] == purging {
            purges[url] = nil
        }
    }

    // MARK: persistence

    private static let listKey = "servers"
    /// Each saved address's pairing id (`Endpoint.pairing`), not secret.
    private static let pairingsKey = "server.pairings"
    /// The single server of versions before several were supported.
    private static let legacyKey = "server.url"

    /// The saved machines' addresses, which say at once whether there are
    /// any; their tokens are the keychain's to give.
    private func savedAddresses() -> [String] {
        var raws = defaults.stringArray(forKey: Self.listKey) ?? []
        if raws.isEmpty, let legacy = defaults.string(forKey: Self.legacyKey) {
            raws = [legacy]
            defaults.set(raws, forKey: Self.listKey)
            defaults.removeObject(forKey: Self.legacyKey)
        }
        return raws
    }

    /// The saved address's pairing id. A machine saved before pairings
    /// were named gets one now: what was kept before it, with no id, is
    /// offered at most, never sent on its own.
    private func pairing(for address: String) -> String {
        if let id = (defaults.dictionary(forKey: Self.pairingsKey) as? [String: String])?[address] {
            return id
        }
        let id = UUID().uuidString
        setPairing(id, for: address)
        return id
    }

    private func setPairing(_ id: String?, for address: String) {
        var all = defaults.dictionary(forKey: Self.pairingsKey) as? [String: String] ?? [:]
        all[address] = id
        defaults.set(all, forKey: Self.pairingsKey)
    }

    /// A development pairing's id, from its address and a digest of its
    /// token, never the token itself.
    private nonisolated static func devPairing(_ url: URL, _ token: String) -> String {
        let digest = SHA256.hash(data: Data("ev-dev-pairing\n\(url.absoluteString)\n\(token)".utf8))
        return "dev-" + digest.withUnsafeBytes(Hex.encode)
    }

    /// Reads the saved machines' tokens, off the main actor, and shows
    /// the machines. An unreadable credential loads as an empty token for
    /// this launch only: nothing is written back, so the stored one
    /// survives.
    private func restore(_ saved: [String]) async {
        let tokens = await vault.tokens(of: saved)
        clients = zip(saved, tokens).compactMap { raw, token in
            URL(string: raw).map { EvClient(endpoint: Endpoint(baseURL: $0, token: token, pairing: pairing(for: raw))) }
        }
        restoring = false
        settleLaunch()
    }
}

/// Where pairing tokens live, one item per endpoint; production uses the
/// keychain, tests a dictionary. Its calls may take long: they are made
/// by the `Vault`, never on the main actor.
protocol CredentialStore: Sendable {
    /// Nil when there is no item; throws when there is one it cannot read.
    func read(account: String) throws -> String?
    func write(_ token: String, account: String) throws
    /// Succeeds when there was no item to delete.
    func delete(account: String) throws
}

/// The one owner of the credential store: its calls run here, one at a
/// time, and the main actor only waits for their answers. A keychain that is slow to answer, as it can be
/// right after the device starts, then delays the machines and no frame.
actor Vault {
    private let store: CredentialStore

    init(store: CredentialStore) {
        self.store = store
    }

    /// The token of each account, empty for one that has none or cannot
    /// be read.
    func tokens(of accounts: [String]) -> [String] {
        accounts.map { (try? store.read(account: $0)) ?? "" }
    }

    /// Writes one pairing's token, or clears it for a machine that needs
    /// none, unless the pairing was canceled while it waited for its turn
    /// here: the last moment it can still change nothing.
    func keep(_ token: String, account: String) throws {
        try Task.checkCancellation()
        if token.isEmpty {
            try store.delete(account: account)
        } else {
            try store.write(token, account: account)
        }
    }

    func delete(account: String) throws {
        try store.delete(account: account)
    }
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
