import Foundation

public extension GitHub {
    /// How current this client's read of a page is: the outcome of its
    /// last request, not the freshness of a server snapshot.
    enum ReadFreshness: Equatable, Sendable {
        /// Nothing read yet.
        case loading
        /// Read at that time; the last refresh succeeded.
        case fresh(Date)
        /// The last refresh failed for a reason that may pass; the read of
        /// `checked` stays in view, marked as not current.
        case stale(checked: Date, reason: ErrorText)
        /// The first read failed for a reason that may pass.
        case failed(ErrorText)
        /// The server's account may no longer see it, or it is gone:
        /// what was read is not shown, nor anything it allowed.
        case gone(ErrorText)
    }

    /// The last good read of a page, across refreshes that fail. Each read
    /// has a generation; only the answer to the latest is applied, so a
    /// read started before a denial cannot bring back what it cleared.
    struct Retained<Value: Sendable>: Sendable {
        public private(set) var value: Value?
        public private(set) var phase = ReadFreshness.loading
        public private(set) var generation = 0

        public init() {}

        /// Starts a read; its answer is applied only if no later read began.
        public mutating func begin() -> Int {
            generation += 1
            return generation
        }

        @discardableResult
        public mutating func apply(_ read: Int, _ result: Result<Value, Error>, at now: Date = Date()) -> Bool {
            guard read == generation else { return false }
            switch result {
            case let .success(fresh):
                value = fresh
                phase = .fresh(now)
            case let .failure(error):
                // a read given up on is not a failure to show.
                guard let reason = ErrorText(error) else { return false }
                if Self.loses(error) {
                    value = nil
                    phase = .gone(reason)
                } else {
                    switch phase {
                    case let .fresh(checked), let .stale(checked, _):
                        phase = .stale(checked: checked, reason: reason)
                    case .loading, .failed, .gone:
                        value = nil
                        phase = .failed(reason)
                    }
                }
            }
            return true
        }

        /// The read is the answer to the last refresh, so what it allows
        /// may be offered.
        public var isCurrent: Bool {
            if case .fresh = phase {
                return true
            }
            return false
        }

        /// An answer that takes access away: the server's GitHub
        /// credential is refused or may not see the item, the item is gone,
        /// or the server no longer admits this client. The server reports
        /// a spent rate limit or an upstream failure as `unavailable`, and
        /// a 403 it did not define, as from a proxy, proves nothing.
        public static func loses(_ error: Error) -> Bool {
            guard let error = error as? EvError else { return false }
            switch (error.status, error.code) {
            case (401, _), (403, "forbidden"), (404, "not_found"): return true
            default: return false
            }
        }
    }
}
