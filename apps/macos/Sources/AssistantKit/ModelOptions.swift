import EvKit
import Foundation

/// Only the models endpoint knows the effective list for a session.
/// Connection details add display names and identify custom Claude connections.
package struct ModelProvider: Identifiable, Equatable, Sendable {
    package let catalog: EvKit.Catalog.Provider
    package var id: String {
        catalog.name
    }

    package let title: String
    package let isClaude: Bool

    package static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.id == rhs.id && lhs.title == rhs.title && lhs.isClaude == rhs.isClaude &&
            lhs.catalog.models == rhs.catalog.models && lhs.catalog.efforts == rhs.catalog.efforts &&
            lhs.catalog.modelEfforts == rhs.catalog.modelEfforts
    }
}

extension Daemon {
    private struct Connections: Decodable {
        struct Connection: Decodable {
            let id: String
            let name: String
            let adapter: String
        }

        let providers: [Connection]
    }

    package func modelProviders(on owner: DaemonInfo.Owner) async throws -> [ModelProvider] {
        try await verify(owner)
        let catalog: EvKit.Catalog = try await read("/v1/models")
        let details: Connections? = try? await read("/v1/providers/settings")
        try Task.checkCancellation()
        let providers = catalog.providers.filter { !$0.name.isEmpty }
        guard !providers.isEmpty else {
            throw DaemonError.invalid("No models are available on this Mac.")
        }
        return providers.map { provider in
            let connection = details?.providers.first { $0.id == provider.name }
            return ModelProvider(
                catalog: provider,
                title: connection?.name ?? provider.name,
                isClaude: (connection?.adapter ?? provider.name) == "claude",
            )
        }
    }
}
