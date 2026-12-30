import Foundation

/// A lost create reply must not turn a retry into a second assistant.
/// An edit always names the revision the person last reviewed.
package enum ProfileWrite: Sendable {
    case create(NewAssistant)
    case rename(Profile, String)
    case instructions(Profile, String)

    package enum Review: Equatable {
        case retry
        case present(Profile)
        case changed(Profile)
    }

    package var id: String {
        switch self {
        case let .create(request): request.id
        case let .rename(old, _), let .instructions(old, _): old.id
        }
    }

    package func submit(via daemon: Daemon, on owner: DaemonInfo.Owner) async throws -> Profile {
        switch self {
        case let .create(request): try await daemon.create(request, on: owner)
        case let .rename(old, name): try await daemon.rename(old, to: name, on: owner)
        case let .instructions(old, text): try await daemon.save(old, instructions: text, on: owner)
        }
    }

    /// A matching value is enough to avoid another write. It does not
    /// establish who wrote it. An absent catalog row cannot authorize
    /// a new ID or an unguarded edit.
    package func check(via daemon: Daemon, on owner: DaemonInfo.Owner) async throws -> Review {
        try await daemon.verify(owner)
        let latest = try await daemon.profiles().named.first { $0.config.id == id }?.config
        try await daemon.verify(owner)
        guard let latest else {
            if case .create = self {
                return .retry
            }
            throw DaemonError.invalid("This assistant is no longer listed.")
        }
        guard !latest.revision.isEmpty else { throw DaemonError.invalid("Missing assistant revision.") }
        switch self {
        case .create: return .present(latest)
        case let .rename(old, _), let .instructions(old, _):
            guard latest.project == old.project else {
                throw DaemonError.invalid("The assistant’s folder changed. Check the assistant list.")
            }
            if latest == old {
                return .retry
            }
            guard latest.revision != old.revision else {
                throw DaemonError.invalid("The assistant changed without a new revision.")
            }
        }
        switch self {
        case let .rename(_, name) where name == latest.name: return .present(latest)
        case let .instructions(_, text) where text == latest.instructions: return .present(latest)
        default: return .changed(latest)
        }
    }
}
