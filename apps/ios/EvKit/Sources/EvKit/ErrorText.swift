import Foundation

/// What to tell a person about a failure: a short sentence that says what
/// happened and what to do, and the raw text for whoever needs it, kept
/// out of the sentence. Every page that shows an error says it this way.
public struct ErrorText: Hashable, Sendable, ExpressibleByStringInterpolation, CustomStringConvertible {
    public var summary: String
    /// The raw error, such as `NSURLErrorDomain -1004`, or the server's
    /// status and code.
    public var detail: String?

    public init(summary: String, detail: String? = nil) {
        self.summary = summary
        self.detail = detail
    }

    /// A message the app wrote itself.
    public init(stringLiteral value: String) {
        self.init(summary: value)
    }

    public init(stringInterpolation: DefaultStringInterpolation) {
        self.init(summary: stringInterpolation.description)
    }

    public var description: String {
        summary
    }

    /// Failures of several named things, such as machines, one a line.
    public init(listing named: [(name: String, text: ErrorText)]) {
        let details = named.compactMap { n in n.text.detail.map { "\(n.name): \($0)" } }
        self.init(
            summary: named.map { "\($0.name): \($0.text.summary)" }.joined(separator: "\n"),
            detail: details.isEmpty ? nil : details.joined(separator: "\n")
        )
    }

    /// The sentence and the raw text under it, for an alert, where
    /// there is room for both and no long press.
    public var whole: String {
        [summary, detail].compactMap(\.self).joined(separator: "\n\n")
    }

    /// The same failure, said of what a person did: "Could not fork: …".
    public func of(_ doing: String) -> ErrorText {
        ErrorText(summary: "\(doing): \(summary)", detail: detail)
    }

    /// Nil for a cancellation: the request was given up on purpose, and
    /// there is nothing to tell.
    public init?(_ error: Error) {
        if error is CancellationError {
            return nil
        }
        if let e = error as? EvError {
            if e.status == 0, let cause = e.cause {
                self.init(cause)
                return
            }
            let said = e.message.isEmpty ? "The server answered with an error." : Self.sentence(e.message)
            let raw = [e.status > 0 ? "HTTP \(e.status)" : nil, e.code.isEmpty ? nil : e.code].compactMap(\.self)
            self.init(summary: said, detail: raw.isEmpty ? nil : raw.joined(separator: " "))
            return
        }
        let ns = error as NSError
        if ns.domain == NSURLErrorDomain {
            if ns.code == NSURLErrorCancelled {
                return nil
            }
            let raw = "\(ns.localizedDescription) (\(ns.domain) \(ns.code))"
            self.init(
                summary: Self.transport(URLError.Code(rawValue: ns.code)) ?? Self.sentence(ns.localizedDescription),
                detail: raw
            )
            return
        }
        // an error type of the app's own words itself; its domain and
        // code are only its type's name.
        let native = !(type(of: error as Any) is NSError.Type)
        self.init(summary: Self.sentence(ns.localizedDescription), detail: native ? nil : "\(ns.domain) \(ns.code)")
    }

    private static func transport(_ code: URLError.Code) -> String? {
        switch code {
        case .cannotConnectToHost, .cannotFindHost, .dnsLookupFailed, .resourceUnavailable:
            "Can't reach the server. Check that it is running and that this device is on its network."
        case .timedOut:
            "The server took too long to answer. Try again."
        case .notConnectedToInternet, .dataNotAllowed, .internationalRoamingOff, .callIsActive:
            "This device is offline. Connect to a network and try again."
        case .networkConnectionLost:
            "The connection dropped. Try again."
        case .secureConnectionFailed, .serverCertificateUntrusted, .serverCertificateHasBadDate,
             .serverCertificateNotYetValid, .serverCertificateHasUnknownRoot, .clientCertificateRejected,
             .clientCertificateRequired, .appTransportSecurityRequiresSecureConnection:
            "Couldn't make a secure connection. Check the server's address and certificate."
        default:
            nil
        }
    }

    /// Server text as a sentence: capitalised, and ended.
    static func sentence(_ text: String) -> String {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let first = trimmed.first else { return trimmed }
        let capital = first.uppercased() + trimmed.dropFirst()
        return ".!?…".contains(capital.last ?? ".") ? capital : capital + "."
    }
}

public extension EvError {
    /// A failure that never reached the server, kept as a refusal with no
    /// status for pages that branch on codes; it still reads as itself.
    init(transport error: Error) {
        self.init(status: 0, code: "", message: error.localizedDescription)
        cause = error
    }
}
