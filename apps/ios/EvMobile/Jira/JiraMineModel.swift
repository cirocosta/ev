import EvKit
import Foundation
import Observation

/// The person's tickets as pages arrive. A refresh starts a new
/// generation: a page asked for before it, and answered after, changes
/// nothing. A page that fails leaves the rows as they were and offers to
/// try again. Once Jira is denied, the rows go with the access: they are
/// not shown as current.
@MainActor @Observable
final class JiraMineModel {
    private(set) var items: [Jira.Item] = []
    private(set) var cursor: String?
    private(set) var loaded = false
    private(set) var error: EvError?
    /// The next page failed; the rows above it stay.
    private(set) var pageFailed = false
    /// Starts again at each refresh. Observed: the footer asks for the
    /// next page per generation, so a refresh that keeps the cursor, after
    /// a page of the old generation was dropped, still asks for it.
    private(set) var generation = 0
    /// The generation whose page is on its way; nil when none is. A
    /// refresh starts a new generation, so an old page never holds back
    /// the new one.
    @ObservationIgnored private var paging: Int?
    /// A refresh's first page is on its way: the next page waits.
    private(set) var refreshing = false
    /// Which first page the rows came from: a page, or its denial, asked
    /// for under another lands nowhere, whatever its cursor (#1498).
    @ObservationIgnored private var committed = 0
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
        refreshing = true
        defer {
            if asked == generation {
                refreshing = false
            }
        }
        do {
            let page = try await fetch(nil)
            guard asked == generation else { return }
            committed += 1
            items = page.items
            cursor = page.cursor
            error = nil
            pageFailed = false
        } catch {
            // a load given up on says nothing, and leaves the page as it
            // was before it began: still loading, or the rows it had.
            guard asked == generation, ErrorText(error) != nil else { return }
            let error = error as? EvError ?? EvError(transport: error)
            self.error = error
            // a busy or unreachable Jira keeps the last rows, with a
            // warning above them; a denied one takes them away.
            if Jira.denies(error) {
                forget()
            }
        }
        loaded = true
    }

    /// Drops what was read: a page still on its way belongs to rows that
    /// are gone, and the cursor that would ask for the next is gone too. A
    /// refresh on its way is not retired: if it succeeds, its rows are
    /// newer than the denial, and its own loading state ends as usual.
    private func forget() {
        committed += 1
        items = []
        cursor = nil
        pageFailed = false
    }

    /// The page after the rows shown, once; nothing while one of this
    /// generation is on its way.
    func more() async {
        guard let next = cursor, paging != committed, !pageFailed, !refreshing else { return }
        let asked = committed
        paging = asked
        defer {
            if paging == asked {
                paging = nil
            }
        }
        do {
            let page = try await fetch(next)
            // a refresh committed meanwhile: this page is the old rows'.
            guard asked == committed, cursor == next else { return }
            let known = Set(items.map(\.key))
            items += page.items.filter { !known.contains($0.key) }
            cursor = page.cursor
        } catch let error as EvError where Jira.denies(error) {
            guard asked == committed else { return }
            self.error = error
            forget()
        } catch {
            // a refresh may have brought another cursor meanwhile: this
            // failure is the old one's, not the new one's.
            guard asked == committed, cursor == next, ErrorText(error) != nil else { return }
            pageFailed = true
        }
    }

    func retry() async {
        pageFailed = false
        await more()
    }
}
