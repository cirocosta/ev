import Foundation

public extension Announcement {
    /// Reads a server's line from a connection: everything before the
    /// first newline, however many pieces it arrives in. Nil when the
    /// connection ends first, when the line passes `limit`, or when it has
    /// not ended within the deadline: a line that did not finish is not
    /// an offer.
    ///
    /// `receive` gives the next bytes, or nil at the end; it is given up
    /// on, by cancellation, when the deadline passes.
    static func line(
        within deadline: Duration = .seconds(3), receive: @escaping @Sendable () async -> Data?
    ) async -> Data? {
        await withTaskGroup(of: Data??.self) { group in
            group.addTask {
                var held = Data()
                while !Task.isCancelled, let chunk = await receive() {
                    held.append(chunk)
                    if let end = held.firstIndex(of: 0x0A) {
                        let line = held[..<end]
                        return .some(line.count <= limit ? Data(line) : nil)
                    }
                    if held.count > limit {
                        break
                    }
                }
                return .some(nil)
            }
            group.addTask {
                try? await Task.sleep(for: deadline)
                return nil
            }
            defer { group.cancelAll() }
            // the reader's answer, or the timer's nil.
            return await group.next().flatMap(\.self).flatMap(\.self)
        }
    }
}

/// What one presentation of the page that finds machines has found, and
/// what it is still asking.
///
/// The page can close and open again while an address is being asked what
/// it is. Each presentation is a generation, and a check carries the one
/// it began in: an answer for a page that is gone adds no offer and
/// removes no marker of the page that is there now.
public struct FinderLedger<Offer> {
    /// One address being asked, by one presentation.
    public struct Ticket: Equatable, Sendable {
        public let url: URL
        let generation: Int
    }

    public private(set) var offers: [Offer] = []
    /// The addresses already added: never asked, never offered.
    public var known: Set<URL> = []
    private var offered: Set<URL> = []
    private var checking: Set<URL> = []
    private var generation = 0
    private var open = false

    public init() {}

    /// Opens a presentation, and names it.
    public mutating func start() -> Int {
        generation += 1
        open = true
        return generation
    }

    /// Closes the presentation: its offers and its checks are gone.
    public mutating func stop() {
        open = false
        offers = []
        offered = []
        checking = []
    }

    /// Whether `generation` is the presentation on screen.
    public func isCurrent(_ generation: Int) -> Bool {
        open && generation == self.generation
    }

    /// Marks `url` as being asked; nil when this presentation is gone, or
    /// the address is known, offered, or already being asked.
    public mutating func begin(_ url: URL, in generation: Int) -> Ticket? {
        guard isCurrent(generation), !known.contains(url), !offered.contains(url),
              checking.insert(url).inserted
        else { return nil }
        return Ticket(url: url, generation: generation)
    }

    /// Ends a check, with the offer it made if the address was a machine.
    /// A check of another presentation ends without a trace here.
    public mutating func finish(_ ticket: Ticket, with offer: Offer?) {
        guard isCurrent(ticket.generation), checking.remove(ticket.url) != nil else { return }
        if let offer, offered.insert(ticket.url).inserted {
            offers.append(offer)
        }
    }
}

extension FinderLedger: Sendable where Offer: Sendable {}

/// What a list that is given again and again had the last time, so only
/// what is new in it is acted on.
public struct Seen<Key: Hashable> {
    private var last: Set<Key> = []

    public init() {}

    /// The keys of `now` that the list before did not have. One that left
    /// is forgotten, and is new again when it returns.
    public mutating func fresh(_ now: Set<Key>) -> Set<Key> {
        defer { last = now }
        return now.subtracting(last)
    }

    /// Takes `key` for not seen: it was not acted on, and is new again in
    /// the next list that has it.
    public mutating func forget(_ key: Key) {
        last.remove(key)
    }
}

extension Seen: Sendable where Key: Sendable {}
