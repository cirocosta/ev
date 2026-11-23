import Foundation

/// What one presentation of the finder has running, so that closing the
/// page stops all of it. Touched from the main actor and from the
/// network's queue, hence the lock. `Endpoint` names a service the
/// network lists.
public final class FinderWork<Endpoint: Hashable>: @unchecked Sendable {
    /// The most held at once: a stranger knocking over and over does not
    /// grow the work without bound.
    public static var limit: Int {
        64
    }

    private let lock = NSLock()
    private var cancels: [UUID: @Sendable () -> Void] = [:]
    private var seen = Seen<Endpoint>()
    private var done = false

    public init() {}

    /// How much is held now.
    var held: Int {
        lock.withLock { cancels.count }
    }

    /// Keeps a way to stop something; nil, with nothing kept, when the
    /// page has closed or too much is held.
    @discardableResult
    public func hold(_ cancel: @escaping @Sendable () -> Void) -> UUID? {
        lock.withLock {
            guard !done, cancels.count < Self.limit else { return nil }
            let id = UUID()
            cancels[id] = cancel
            return id
        }
    }

    /// Lets go of what finished by itself; false when the page closed
    /// first, and its result is no longer wanted.
    @discardableResult
    public func release(_ id: UUID) -> Bool {
        lock.withLock { cancels.removeValue(forKey: id) != nil && !done }
    }

    /// Asks an address what it is, as the page's work: closing the page
    /// cancels the check.
    @discardableResult
    public func check(_ operation: @escaping @Sendable () async -> Void) -> Bool {
        let check = Task { await operation() }
        return hold { check.cancel() } != nil
    }

    public func fresh(_ endpoints: Set<Endpoint>) -> Set<Endpoint> {
        lock.withLock { seen.fresh(endpoints) }
    }

    public func cancel() {
        let all = lock.withLock {
            done = true
            defer { cancels = [:] }
            return Array(cancels.values)
        }
        all.forEach { $0() }
    }
}
