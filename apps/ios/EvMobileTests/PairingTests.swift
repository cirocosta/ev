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

/// The widget's "Dictate a task" on a phone with no machine leads to
/// setup. The destination waits for the first machine; the request to
/// listen does not, however long setup takes, and nothing asks twice.
@MainActor
@Test
func aDictationTapBeforeSetupOpensTheComposerSilent() throws {
    let defaults = try #require(UserDefaults(suiteName: "launch-\(UUID())"))
    let model = AppModel(store: Credentials(), defaults: defaults, environment: [:])
    model.arrive(.new(speaking: true))
    #expect(model.launch == .new(speaking: false))

    // the first machine is added; the board comes up and takes the launch.
    try model.keep(Endpoint(baseURL: #require(URL(string: "http://a.test:7448")), token: ""))
    #expect(model.takeLaunch() == .new(speaking: false))
    #expect(model.takeLaunch() == nil)

    // with a machine there, a fresh tap asks to listen, once.
    model.arrive(.new(speaking: true))
    #expect(model.takeLaunch() == .new(speaking: true))
    #expect(model.takeLaunch() == nil)
}
