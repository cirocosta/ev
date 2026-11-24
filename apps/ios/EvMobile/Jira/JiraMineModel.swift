import EvKit
import Foundation
import Observation

/// The person's tickets as pages arrive. A refresh starts a new
/// generation: a page asked for before it, and answered after, changes
/// nothing. A page that fails leaves the rows as they were and offers to
/// try again.
@MainActor @Observable
final class JiraMineModel {
    private(set) var items: [Jira.Item] = []
    private(set) var cursor: String?
    private(set) var loaded = false
    private(set) var error: EvError?
    /// The next page failed; the rows above it stay.
    private(set) var pageFailed = false
    @ObservationIgnored private var generation = 0
    /// The generation whose page is on its way; nil when none is. A
    /// refresh starts a new generation, so an old page never holds back
    /// the new one.
    @ObservationIgnored private var paging: Int?
    @ObservationIgnored private let fetch: @Sendable (String?) async throws -> Jira.Page

    init(fetch: @escaping @Sendable (String?) async throws -> Jira.Page) {
        self.fetch = fetch
    }

    convenience init(client: EvClient) {
        self.init { cursor in try await client.jiraMine(cursor: cursor) }
    }

    func load() async {
        generation += 1
        let asked = generation
        do {
            let page = try await fetch(nil)
            guard asked == generation else { return }
            items = page.items
            cursor = page.cursor
            error = nil
            pageFailed = false
        } catch {
            guard asked == generation else { return }
            self.error = error as? EvError ?? EvError(status: 0, code: "", message: error.localizedDescription)
        }
        loaded = true
    }

    /// The page after the rows shown, once; nothing while one of this
    /// generation is on its way.
    func more() async {
        guard let next = cursor, paging != generation, !pageFailed else { return }
        let asked = generation
        paging = asked
        defer {
            if paging == asked {
                paging = nil
            }
        }
        do {
            let page = try await fetch(next)
            // a refresh while it was on its way made it obsolete.
            guard asked == generation, cursor == next else { return }
            let known = Set(items.map(\.key))
            items += page.items.filter { !known.contains($0.key) }
            cursor = page.cursor
        } catch {
            guard asked == generation else { return }
            pageFailed = true
        }
    }

    func retry() async {
        pageFailed = false
        await more()
    }
}
