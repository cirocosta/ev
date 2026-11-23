import EvKit
import Foundation
import Network
import Observation

/// The machines found without anything typed, while the page that adds
/// one is open.
///
/// Two ways, for two networks. On the same Wi-Fi, servers advertise
/// themselves over Bonjour (`_ev._tcp`) and the phone browses for them. On
/// a tailnet there is no such thing, and a phone cannot list the tailnet's
/// machines; but each server can list its owner's phones, so the phone
/// listens on a port and the servers come to it (see `Announcement`).
///
/// A machine is offered only once it has answered as an ev server at the
/// address found: what a stranger says, on either network, is a hint.
///
/// The finder's work belongs to one presentation of the page. Closing the
/// page cancels its listener, its connections and its checks, and what
/// still arrives from them is told apart by its generation and dropped
/// (see `FinderLedger`).
@MainActor @Observable
final class MachineFinder {
    struct Offer: Identifiable, Equatable, Sendable {
        enum Place { case network, tailnet }

        var name: String
        var url: URL
        var place: Place
        /// The server asks for a token: a tap leads to the token, not in.
        var wantsToken: Bool

        var id: URL {
            url
        }
    }

    var offers: [Offer] {
        ledger.offers
    }

    /// The addresses already added: not offered again.
    var known: Set<URL> {
        get { ledger.known }
        set { ledger.known = newValue }
    }

    /// Whether the page shows how the finder stands, for a ui test to
    /// read: a phone can refuse the listening or the browsing, and then
    /// nothing is ever found. Off unless a run asks, so a person's page
    /// publishes no line per knock and has no element only a test reads.
    static let diagnoses = ProcessInfo.processInfo.environment["EV_FINDER_STATUS"] != nil
    private(set) var status = ""
    @ObservationIgnored private var listening = "idle"
    @ObservationIgnored private var browsing = "idle"
    @ObservationIgnored private var knocked = "none"
    private var ledger = FinderLedger<Offer>()
    /// What the presentation on screen has running.
    @ObservationIgnored private var work: FinderWork?
    @ObservationIgnored private let queue = DispatchQueue(label: "ev.finder")

    func start() {
        guard work == nil else { return }
        let generation = ledger.start()
        let work = FinderWork()
        self.work = work
        (listening, browsing, knocked) = ("idle", "idle", "none")
        listen(generation, work)
        browse(generation, work)
    }

    func stop() {
        work?.cancel()
        work = nil
        ledger.stop()
    }

    // MARK: tailnet: servers come to the phone

    private func listen(_ generation: Int, _ work: FinderWork) {
        guard let port = NWEndpoint.Port(rawValue: Announcement.port),
              let listener = try? NWListener(using: .tcp, on: port)
        else {
            note(generation, listener: "could not be made")
            return
        }
        listener.newConnectionHandler = { [weak self, queue] connection in
            // a page that closed, or too many callers at once: not heard.
            guard let id = work.hold({ connection.cancel() }) else {
                connection.cancel()
                return
            }
            connection.start(queue: queue)
            Task {
                // one short line, then the server hangs up; however it is
                // cut on the way, it is read through its newline.
                let line = await Announcement.line { await Self.receive(connection) }
                let sender = Self.host(of: connection.currentPath?.remoteEndpoint ?? connection.endpoint)
                connection.cancel()
                // false when the page closed meanwhile: nothing crosses over.
                guard work.release(id) else { return }
                let offer = line.flatMap { line in sender.flatMap { Announcement.offer(line: line, from: $0) } }
                await self?.heard(offer?.name, offer?.url, from: sender, generation)
            }
        }
        if Self.diagnoses {
            listener.stateUpdateHandler = { [weak self] state in
                Task { @MainActor in self?.note(generation, listener: "\(state)") }
            }
        }
        listener.start(queue: queue)
        work.hold { listener.cancel() }
    }

    private func heard(_ name: String?, _ url: URL?, from sender: String?, _ generation: Int) {
        // what the last knock was, for a test to read.
        note(generation, knock: "\(sender ?? "?") \(url == nil ? "dropped" : "taken")")
        if let name, let url {
            found(name, at: url, place: .tailnet, generation)
        }
    }

    // MARK: the same network: the phone looks for servers

    private func browse(_ generation: Int, _ work: FinderWork) {
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: "_ev._tcp", domain: nil), using: .tcp)
        browser.browseResultsChangedHandler = { [weak self, queue] results, _ in
            // the list comes whole each time: only what is new in it is
            // asked where it is.
            let fresh = work.fresh(Set(results.map(\.endpoint)))
            for result in results where fresh.contains(result.endpoint) {
                guard case let .service(service, _, _, _) = result.endpoint else { continue }
                // the machine's own name, where its record gives one: the
                // service's name is made to be unique, not to be read.
                let name: String = if case let .bonjour(record) = result.metadata,
                                      let given = record["name"], !given.isEmpty
                {
                    given
                } else {
                    service
                }
                // a service is a name until a connection says where it is.
                let connection = NWConnection(to: result.endpoint, using: .tcp)
                guard let id = work.hold({ connection.cancel() }) else { continue }
                connection.stateUpdateHandler = { state in
                    switch state {
                    case .ready:
                        let url = Self.url(of: connection.currentPath?.remoteEndpoint)
                        connection.cancel()
                        if work.release(id), let url {
                            Task { @MainActor in self?.found(name, at: url, place: .network, generation) }
                        }
                    case .failed, .cancelled:
                        connection.cancel()
                        work.release(id)
                    default:
                        break
                    }
                }
                connection.start(queue: queue)
                // a service that is never reached is not waited for.
                queue.asyncAfter(deadline: .now() + 5) { connection.cancel() }
            }
        }
        if Self.diagnoses {
            browser.stateUpdateHandler = { [weak self] state in
                Task { @MainActor in self?.note(generation, browser: "\(state)") }
            }
        }
        browser.start(queue: queue)
        work.hold { browser.cancel() }
    }

    /// Only the presentation on screen says how it stands: a listener
    /// canceled with the page before it must not read as this one's.
    private func note(_ generation: Int, listener: String? = nil, browser: String? = nil, knock: String? = nil) {
        guard Self.diagnoses, ledger.isCurrent(generation) else { return }
        listening = listener ?? listening
        browsing = browser ?? browsing
        knocked = knock ?? knocked
        status = "listener: \(listening), browser: \(browsing), knock: \(knocked)"
    }

    // MARK: a hint becomes an offer

    /// Asks the address what it is, and offers it if it is an ev server.
    private func found(_ name: String, at url: URL, place: Offer.Place, _ generation: Int) {
        guard let work, let ticket = ledger.begin(url, in: generation) else {
            if known.contains(url) {
                note(generation, knock: "\(url.absoluteString) is already a machine here")
            }
            return
        }
        let check = Task {
            let offer = await Self.ask(name, at: url, place: place)
            if offer == nil {
                note(generation, knock: "\(url.absoluteString) did not answer as ev")
            }
            // a check of a page that closed ends without a trace.
            ledger.finish(ticket, with: Task.isCancelled ? nil : offer)
        }
        work.hold { check.cancel() }
    }

    /// With no credentials, as a search for a typed name asks.
    private nonisolated static func ask(_ name: String, at url: URL, place: Offer.Place) async -> Offer? {
        switch await Discovery.search([url]) {
        case .found: Offer(name: name, url: url, place: place, wantsToken: false)
        case .needsToken: Offer(name: name, url: url, place: place, wantsToken: true)
        default: nil
        }
    }

    /// The connection's next bytes; nil at its end, or once it is canceled.
    private nonisolated static func receive(_ connection: NWConnection) async -> Data? {
        await withTaskCancellationHandler {
            await withCheckedContinuation { waiting in
                connection.receive(minimumIncompleteLength: 1, maximumLength: Announcement.limit + 1) { data, _, _, _ in
                    waiting.resume(returning: data?.isEmpty == false ? data : nil)
                }
            }
        } onCancel: {
            connection.cancel()
        }
    }

    private nonisolated static func host(of endpoint: NWEndpoint?) -> String? {
        guard case let .hostPort(host, _)? = endpoint else { return nil }
        switch host {
        case let .ipv4(address): return "\(address)"
        case let .ipv6(address): return "\(address)"
        case let .name(name, _): return name
        @unknown default: return nil
        }
    }

    private nonisolated static func url(of endpoint: NWEndpoint?) -> URL? {
        guard case let .hostPort(_, port)? = endpoint, let host = host(of: endpoint) else { return nil }
        // an address of one link only works with the link named, and a
        // URL has no place for that: such a machine is found again at an
        // address that travels, or not offered.
        guard !host.lowercased().hasPrefix("fe80:") else { return nil }
        let bare = String(host.prefix { $0 != "%" })
        return URL(string: bare.contains(":") ? "http://[\(bare)]:\(port.rawValue)" : "http://\(bare):\(port.rawValue)")
    }
}

/// What one presentation of the finder has running, so that closing the
/// page stops all of it. Touched from the main actor and from the
/// network's queue, hence the lock.
final class FinderWork: @unchecked Sendable {
    /// The most held at once: a stranger knocking over and over does not
    /// grow the work without bound.
    static let limit = 64

    private let lock = NSLock()
    private var cancels: [UUID: @Sendable () -> Void] = [:]
    private var seen = Seen<NWEndpoint>()
    private var done = false

    /// Keeps a way to stop something; nil, with nothing kept, when the
    /// page has closed or too much is held.
    @discardableResult
    func hold(_ cancel: @escaping @Sendable () -> Void) -> UUID? {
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
    func release(_ id: UUID) -> Bool {
        lock.withLock { cancels.removeValue(forKey: id) != nil && !done }
    }

    func fresh(_ endpoints: Set<NWEndpoint>) -> Set<NWEndpoint> {
        lock.withLock { seen.fresh(endpoints) }
    }

    func cancel() {
        let all = lock.withLock {
            done = true
            defer { cancels = [:] }
            return Array(cancels.values)
        }
        all.forEach { $0() }
    }
}
