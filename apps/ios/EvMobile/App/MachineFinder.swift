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
@MainActor @Observable
final class MachineFinder {
    struct Offer: Identifiable, Equatable {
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

    private(set) var offers: [Offer] = []
    /// How the listening and the browsing stand, for a test to read: a
    /// phone can refuse either, and then nothing is ever found.
    private(set) var status = "listener: idle, browser: idle"
    @ObservationIgnored private var listening = "idle"
    @ObservationIgnored private var browsing = "idle"
    @ObservationIgnored private var knocked = "none"
    /// The addresses already added: not offered again.
    @ObservationIgnored var known: Set<URL> = []
    @ObservationIgnored private var listener: NWListener?
    @ObservationIgnored private var browser: NWBrowser?
    @ObservationIgnored private var checking: Set<URL> = []
    @ObservationIgnored private let queue = DispatchQueue(label: "ev.finder")

    func start() {
        guard listener == nil, browser == nil else { return }
        listen()
        browse()
    }

    func stop() {
        listener?.cancel()
        browser?.cancel()
        listener = nil
        browser = nil
        offers = []
        checking = []
    }

    // MARK: tailnet: servers come to the phone

    private func listen() {
        guard let port = NWEndpoint.Port(rawValue: Announcement.port),
              let listener = try? NWListener(using: .tcp, on: port)
        else {
            note(listener: "could not be made")
            return
        }
        listener.newConnectionHandler = { [weak self, queue] connection in
            connection.start(queue: queue)
            // one short line, then the server hangs up.
            connection.receive(minimumIncompleteLength: 1, maximumLength: Announcement.limit) { data, _, _, _ in
                let sender = Self.host(of: connection.currentPath?.remoteEndpoint ?? connection.endpoint)
                connection.cancel()
                let offer = data.flatMap { $0.split(separator: 0x0A, maxSplits: 1).first }.flatMap { line in
                    sender.flatMap { Announcement.offer(line: Data(line), from: $0) }
                }
                Task { @MainActor in
                    // what the last knock was, for a test to read.
                    self?.note(knock: "\(sender ?? "?") \(offer == nil ? "dropped" : "taken")")
                    if let offer {
                        self?.found(offer.name, at: offer.url, place: .tailnet)
                    }
                }
            }
        }
        listener.stateUpdateHandler = { [weak self] state in
            Task { @MainActor in self?.note(listener: "\(state)") }
        }
        listener.start(queue: queue)
        self.listener = listener
    }

    // MARK: the same network: the phone looks for servers

    private func browse() {
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: "_ev._tcp", domain: nil), using: .tcp)
        browser.browseResultsChangedHandler = { [weak self, queue] results, _ in
            for result in results {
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
                connection.stateUpdateHandler = { state in
                    switch state {
                    case .ready:
                        let url = Self.url(of: connection.currentPath?.remoteEndpoint)
                        connection.cancel()
                        if let url {
                            Task { @MainActor in self?.found(name, at: url, place: .network) }
                        }
                    case .failed, .cancelled:
                        connection.cancel()
                    default:
                        break
                    }
                }
                connection.start(queue: queue)
            }
        }
        browser.stateUpdateHandler = { [weak self] state in
            Task { @MainActor in self?.note(browser: "\(state)") }
        }
        browser.start(queue: queue)
        self.browser = browser
    }

    private func note(listener: String? = nil, browser: String? = nil, knock: String? = nil) {
        listening = listener ?? listening
        browsing = browser ?? browsing
        knocked = knock ?? knocked
        status = "listener: \(listening), browser: \(browsing), knock: \(knocked)"
    }

    // MARK: a hint becomes an offer

    /// Asks the address what it is, and offers it if it is an ev server.
    private func found(_ name: String, at url: URL, place: Offer.Place) {
        guard listener != nil || browser != nil, !known.contains(url), !checking.contains(url),
              !offers.contains(where: { $0.url == url })
        else {
            if known.contains(url) {
                note(knock: "\(url.absoluteString) is already a machine here")
            }
            return
        }
        checking.insert(url)
        Task {
            defer { checking.remove(url) }
            let wantsToken: Bool
            do {
                _ = try await EvClient(endpoint: Endpoint(baseURL: url, token: "")).info()
                wantsToken = false
            } catch let e as EvError where e.status == 401 {
                wantsToken = true
            } catch {
                note(knock: "\(url.absoluteString) did not answer as ev: \(error.localizedDescription)")
                return
            }
            // the page may have closed while the machine was asked.
            guard listener != nil || browser != nil, !offers.contains(where: { $0.url == url }) else { return }
            offers.append(Offer(name: name, url: url, place: place, wantsToken: wantsToken))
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
