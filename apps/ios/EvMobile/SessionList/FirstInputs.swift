import EvKit
import Foundation

/// The message a session was started with, kept on the phone from the
/// moment the session exists until its server has it (#1566). The page
/// that sends it may never get to: the system can end the app between
/// the start and the send. Opening the session again sends it once more
/// under the same id, which the server knows if it already has it.
struct FirstInput: Codable, Hashable {
    let id: String
    let text: String
}

@MainActor
final class FirstInputs {
    static let shared = FirstInputs()

    private struct Entry: Codable {
        let server: URL
        let session: String
        let input: FirstInput
        let at: Date
    }

    private let defaults: UserDefaults
    private static let key = "start.first-inputs"
    /// A start older than this is not sent again: the person has
    /// moved on, and a prompt sent a day late would surprise them.
    static let lifetime: TimeInterval = 24 * 60 * 60

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// The id a start's first message goes under, kept with it before
    /// anything else can end the app. A start with no message, as one by
    /// voice, keeps nothing.
    func start(_ text: String, for ref: SessionRef) -> String {
        let id = EvID.make()
        if !text.isEmpty {
            keep(FirstInput(id: id, text: text), for: ref)
        }
        return id
    }

    /// Keeps `input` for the session at `ref` until it is settled.
    func keep(_ input: FirstInput, for ref: SessionRef, now: Date = .now) {
        let fresh = entries(now: now).filter { $0.input.id != input.id }
        save(fresh + [Entry(server: ref.server, session: ref.id, input: input, at: now)])
    }

    /// The first message the session at `ref` has yet to be sent, if any.
    func pending(_ ref: SessionRef, now: Date = .now) -> FirstInput? {
        entries(now: now).last { $0.server == ref.server && $0.session == ref.id }?.input
    }

    /// The server has the input with this id, or said it never will.
    func settle(_ id: String) {
        let all = entries(now: .now)
        let kept = all.filter { $0.input.id != id }
        if kept.count != all.count {
            save(kept)
        }
    }

    private func entries(now: Date) -> [Entry] {
        guard let data = defaults.data(forKey: Self.key),
              let all = try? JSONDecoder().decode([Entry].self, from: data)
        else { return [] }
        return all.filter { now.timeIntervalSince($0.at) < Self.lifetime }
    }

    private func save(_ entries: [Entry]) {
        if entries.isEmpty {
            defaults.removeObject(forKey: Self.key)
        } else if let data = try? JSONEncoder().encode(entries) {
            defaults.set(data, forKey: Self.key)
        }
    }
}
