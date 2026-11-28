import Foundation

extension GitHub {
    /// Last good first pages of ordinary open lists, shared by the overview
    /// and the list on this pairing. Prefetch survives navigation between them.
    actor OpenPages {
        private struct Saved {
            let page: Page
            let checked: ContinuousClock.Instant
        }

        private struct Read {
            let id: UUID
            let task: Task<Page, Error>
        }

        private var saved: [ListQuery: Saved] = [:]
        private var reads: [ListQuery: Read] = [:]

        func recent(_ query: ListQuery) -> Page? {
            guard let value = saved[query], value.checked.duration(to: .now) < .seconds(300) else { return nil }
            return value.page
        }

        func needsRefresh(_ query: ListQuery) -> Bool {
            guard let checked = saved[query]?.checked else { return true }
            return checked.duration(to: .now) >= .seconds(15)
        }

        func read(_ query: ListQuery, refresh: Bool, using client: EvClient) async throws -> Page {
            if let inFlight = reads[query] {
                return try await inFlight.task.value
            }
            if !refresh, !needsRefresh(query), let value = saved[query] {
                return value.page
            }
            let id = UUID()
            let task = Task {
                defer {
                    if reads[query]?.id == id {
                        reads[query] = nil
                    }
                }
                do {
                    let page = try await client.githubList(query.repository, kind: query.kind, state: "open", page: 1)
                    guard page.matches(query, cursor: 1) else {
                        throw EvError(status: 0, code: "", message: "The server answered for another list")
                    }
                    // A forgotten read must neither repopulate the cache nor
                    // deliver its page to callers waiting on the shared task.
                    guard reads[query]?.id == id else { throw CancellationError() }
                    try Task.checkCancellation()
                    saved[query] = Saved(page: page, checked: .now)
                    if saved.count > 24, let oldest = saved.min(by: { $0.value.checked < $1.value.checked }) {
                        saved[oldest.key] = nil
                    }
                    return page
                } catch {
                    if reads[query]?.id == id, GitHub.Retained<Page>.loses(error) {
                        saved[query] = nil
                    }
                    throw error
                }
            }
            reads[query] = Read(id: id, task: task)
            return try await task.value
        }

        func forget(_ query: ListQuery) {
            saved[query] = nil
            reads.removeValue(forKey: query)?.task.cancel()
        }

        func forgetPulls(_ repository: Repository) {
            let queries = Set(saved.keys).union(reads.keys)
            for query in queries where query.repository == repository && query.kind == .pull {
                forget(query)
            }
        }
    }
}

public extension EvClient {
    func prefetchGitHubOpen(_ query: GitHub.ListQuery) async {
        guard query.keepsFirstPage else { return }
        _ = try? await githubOpenPages.read(query, refresh: false, using: self)
    }

    func savedGitHubOpen(_ query: GitHub.ListQuery) async -> GitHub.Page? {
        guard query.keepsFirstPage else { return nil }
        return await githubOpenPages.recent(query)
    }

    func shouldRefreshGitHubOpen(_ query: GitHub.ListQuery) async -> Bool {
        guard query.keepsFirstPage else { return false }
        return await githubOpenPages.needsRefresh(query)
    }

    /// Fence cached and coalesced pull pages before revalidation after a write.
    func forgetGitHubOpenPulls(_ repository: GitHub.Repository) async {
        await githubOpenPages.forgetPulls(repository)
    }

    func forgetGitHubOpen(_ query: GitHub.ListQuery) async {
        await githubOpenPages.forget(query)
    }
}
