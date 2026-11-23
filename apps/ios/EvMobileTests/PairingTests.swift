@testable import ev
import EvKit
import Foundation
import Testing

/// Credentials in memory, with every write and delete recorded; an
/// account in `unreadable` fails to read, as a locked keychain does.
@MainActor
final class Credentials: CredentialStore {
    var items: [String: String] = [:]
    var unreadable: Set<String> = []
    var failing: Set<String> = []
    private(set) var changes: [String] = []

    struct Refused: Error {}

    func read(account: String) throws -> String? {
        if unreadable.contains(account) {
            throw Refused()
        }
        return items[account]
    }

    func write(_ token: String, account: String) throws {
        changes.append("write \(account)")
        if failing.contains(account) {
            throw Refused()
        }
        items[account] = token
    }

    func delete(account: String) throws {
        changes.append("delete \(account)")
        if failing.contains(account) {
            throw Refused()
        }
        items[account] = nil
    }
}

/// Pairing changes one endpoint at a time: an unreadable credential for
/// A is never mistaken for an empty one, so adding B leaves A alone.
@MainActor
@Test
func addingAMachineLeavesTheOthersCredentialsAlone() throws {
    let a = "http://a.test:7448"
    let b = try #require(URL(string: "http://b.test:7448"))
    let defaults = try #require(UserDefaults(suiteName: "pairing-\(UUID())"))
    defaults.set([a], forKey: "servers")
    let store = Credentials()
    store.items[a] = "token-a"
    store.unreadable = [a]

    let model = AppModel(store: store, defaults: defaults, environment: [:])
    #expect(model.endpoints.map(\.baseURL.absoluteString) == [a])

    try model.keep(Endpoint(baseURL: b, token: "token-b"))
    #expect(store.changes == ["write \(b.absoluteString)"])
    #expect(store.items[a] == "token-a")
    #expect(defaults.stringArray(forKey: "servers") == [a, b.absoluteString])

    // a refused write surfaces before the list changes.
    store.failing = [b.absoluteString]
    #expect(throws: Credentials.Refused.self) { try model.keep(Endpoint(baseURL: b, token: "other")) }
    #expect(throws: Credentials.Refused.self) { try model.remove(b) }
    #expect(model.endpoints.map(\.baseURL.absoluteString) == [a, b.absoluteString])
    #expect(!store.changes.contains { $0.hasSuffix(a) })
}
