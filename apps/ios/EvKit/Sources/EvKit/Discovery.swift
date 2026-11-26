import Foundation

/// Finding the port an ev server took, when a person typed a machine's
/// bare name (see `Address`).
///
/// A search is not a connection. It asks every candidate what it is
/// without credentials, so a token a person typed never goes to a port
/// they did not choose; it ends at its deadline, and what it says is an
/// address to connect to, or the reason there is none. Connecting, with
/// credentials, is to one exact address and is the caller's.
public enum Discovery {
    public enum Outcome: Equatable, Sendable {
        /// An ev server that lets this device in with no token.
        case found(URL)
        /// An ev server that asks for a token, at this exact address.
        case needsToken(URL)
        /// An ev server that cannot be used, and why: another API
        /// version, or sessions that cannot be read.
        case unusable(URL, reason: String)
        /// Every candidate answered, and none as ev.
        case noMatch
        /// Some candidate never answered within the deadline.
        case deadline
        /// The search was canceled, as when its page closed.
        case canceled
    }

    /// Sends one request; a test puts a made-up network here.
    public typealias Transport = @Sendable (URLRequest) async throws -> (Data, URLResponse)

    /// Whether these candidates are a search at all: an address that names
    /// its port is one candidate, and is connected to as it is.
    public static func isSearch(_ candidates: [URL]) -> Bool {
        candidates.count > 1
    }

    /// Searches over the network, with a session of its own that keeps no
    /// credentials or cookies and ends with the search.
    public static func search(
        _ candidates: [URL], within limit: Duration = .seconds(6), listing: Bool = true
    ) async -> Outcome {
        let config = URLSessionConfiguration.ephemeral
        config.waitsForConnectivity = false
        let session = URLSession(configuration: config)
        defer { session.invalidateAndCancel() }
        return await search(candidates, within: limit, listing: listing) { try await session.data(for: $0) }
    }

    /// Asks every candidate at once. The first that lets this device in
    /// wins; otherwise, once all have answered or the deadline passed, the
    /// lowest port that asks for a token, then one that cannot be used.
    ///
    /// `listing` also reads each server's session list, as connecting
    /// would: a typed name is kept as the search found it, so the search
    /// checks it whole. A machine that turned up by itself is only offered,
    /// and its list, which can be large, waits until a person adds it.
    public static func search(
        _ candidates: [URL], within limit: Duration, listing: Bool = true, transport: @escaping Transport
    ) async -> Outcome {
        let seconds = Double(limit.components.seconds) + Double(limit.components.attoseconds) / 1e18
        let (open, answers, timedOut) = await withTaskGroup(of: (Int, Answer)?.self) { group in
            for (i, url) in candidates.enumerated() {
                group.addTask { await (i, ask(url, timeout: seconds, listing: listing, transport: transport)) }
            }
            // a port nothing listens on may never answer: not waited for.
            group.addTask {
                try? await Task.sleep(for: limit)
                return nil
            }
            // whatever is still asking stops with the search.
            defer { group.cancelAll() }
            var answers: [Int: Answer] = [:]
            for await result in group {
                guard let (i, answer) = result else {
                    return (URL?.none, answers, true)
                }
                if answer == .open {
                    return (candidates[i], answers, false)
                }
                answers[i] = answer
                if answers.count == candidates.count {
                    break
                }
            }
            return (nil, answers, false)
        }
        // a canceled search also ends its timer: that is no deadline.
        if Task.isCancelled {
            return .canceled
        }
        if let open {
            return .found(open)
        }
        let order = answers.keys.sorted()
        if let i = order.first(where: { answers[$0] == .locked }) {
            return .needsToken(candidates[i])
        }
        for i in order {
            if case let .unusable(reason) = answers[i] {
                return .unusable(candidates[i], reason: reason)
            }
        }
        return timedOut ? .deadline : .noMatch
    }

    /// What one address is.
    enum Answer: Equatable, Sendable {
        case open, locked, none
        case unusable(String)
    }

    /// Asks one address what it is, and with `listing` whether its
    /// sessions can be read, with no credentials, as the app's first two
    /// requests would. A server refuses its info too to a device it does
    /// not let in, so the info alone says open or locked.
    static func ask(_ url: URL, timeout: TimeInterval, listing: Bool, transport: Transport) async -> Answer {
        func get(_ path: String) async throws -> Data {
            var request = EvClient.request(base: url, path: path)
            // the deadline is the request's own too: a transport that
            // misses the cancellation still stops there.
            request.timeoutInterval = timeout
            let (data, response) = try await transport(request)
            try EvClient.check(response, data)
            return data
        }
        do {
            let info = try await JSONDecoder().decode(ServerInfo.self, from: get("/v1/info"))
            guard info.api == evAPIVersion else {
                return .unusable(EvError.incompatible(info.api).message)
            }
            guard listing else { return .open }
            do {
                _ = try await JSONDecoder().decode([SessionInfo].self, from: get("/v1/sessions"))
                return .open
            } catch let e as EvError where e.wantsToken {
                return .locked
            } catch is CancellationError {
                return .none
            } catch let e as URLError where e.code == .cancelled {
                return .none
            } catch {
                return .unusable(ErrorText(error).map { $0.of("Its sessions could not be read").summary } ?? "")
            }
        } catch let e as EvError where e.wantsToken {
            return .locked
        } catch {
            return .none
        }
    }
}

extension EvClient {
    /// A request that names this app and carries no credentials.
    static func request(base: URL, path: String) -> URLRequest {
        var components = URLComponents(url: base, resolvingAgainstBaseURL: false)!
        components.path = (components.path.hasSuffix("/") ? String(components.path.dropLast()) : components.path) + path
        components.fragment = nil
        var request = URLRequest(url: components.url!)
        request.setValue(makeName(), forHTTPHeaderField: "X-Ev-Client")
        return request
    }
}

extension EvError {
    /// An ev server's own refusal for want of a token; another program's
    /// 401 carries no such code, and is no machine to give a token to.
    var wantsToken: Bool {
        status == 401 && code == "unauthorized"
    }
}
