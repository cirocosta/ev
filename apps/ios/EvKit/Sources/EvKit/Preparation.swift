import Foundation

/// Sessions that start from inputs: the server composes a volume for the
/// session and reports each slow step while it does.
public extension EvClient {
    /// A Git repository a session starts from: the server gives the session
    /// a volume of its own with a checkout of the branch in `name`. Or a
    /// pull request: its discussion and a checkout of its head, which the
    /// server reaches with its own GitHub credential.
    struct Repository: Hashable, Codable, Sendable {
        public var url: String
        public var branch: String
        /// The pull request's web address; the address alone selects it.
        public var pullRequest: String?

        public init(url: String, branch: String) {
            self.branch = branch
            // issue-derived GitHub URLs end in a slash even for the same checkout.
            if url.hasSuffix("/"), let address = URL(string: url),
               address.scheme == "https", address.host() == "github.com", address.port == nil,
               address.user() == nil, address.password() == nil, address.query() == nil, address.fragment() == nil,
               address.path().split(separator: "/").count == 2
            {
                self.url = String(url.dropLast())
            } else {
                self.url = url
            }
        }

        public init(pullRequest: String) {
            url = pullRequest
            branch = ""
            self.pullRequest = pullRequest
        }

        /// A pull request named by a pasted address, such as
        /// `https://github.com/cirocosta/ev/pull/123`.
        public static func pull(_ raw: String) -> Repository? {
            let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            let address = text.contains("://") ? text : "https://\(text)"
            guard let url = URL(string: address), url.scheme == "https", url.host() != nil else { return nil }
            let parts = url.path().split(separator: "/").map(String.init)
            guard parts.count >= 4, parts[2] == "pull", let number = Int(parts[3]), number > 0 else { return nil }
            return Repository(pullRequest: "https://\(url.host()!)/\(parts[0])/\(parts[1])/pull/\(number)")
        }

        /// `owner/name#number` of a pull request.
        public var pullName: String? {
            guard let pullRequest, let url = URL(string: pullRequest) else { return nil }
            let parts = url.path().split(separator: "/")
            guard parts.count >= 4 else { return nil }
            return "\(parts[0])/\(parts[1])#\(parts[3])"
        }

        /// The checkout's directory in the session: the repository's name,
        /// or `pr-NUMBER` for a pull request.
        public var name: String {
            if let pullName, let number = pullName.split(separator: "#").last {
                return "pr-\(number)"
            }
            let last = url.split(whereSeparator: { $0 == "/" || $0 == ":" }).last.map(String.init) ?? ""
            let name = last.hasSuffix(".git") ? String(last.dropLast(4)) : last
            return name.isEmpty ? "checkout" : name
        }

        /// How a menu says it: `name · branch`, or `owner/name#number`.
        public var label: String {
            pullName ?? (branch.isEmpty ? name : "\(name) · \(branch)")
        }

        /// What the server takes as the input.
        var input: [String: String] {
            if let pullRequest {
                return ["name": name, "pull_request": pullRequest]
            }
            return ["name": name, "repository": url, "branch": branch]
        }
    }

    /// An issue captured by the server into its own input directory.
    struct GitHubIssueInput: Hashable, Sendable {
        public let number: Int
        public let url: URL

        public init?(number: Int, address: String?, repository: GitHub.Repository) {
            guard number > 0, let address, let url = URL(string: address),
                  url.scheme == "https", url.host() != nil, url.user() == nil, url.password() == nil,
                  url.query() == nil, url.fragment() == nil,
                  url.path().caseInsensitiveCompare("/\(repository.fullName)/issues/\(number)") == .orderedSame
            else { return nil }
            self.number = number
            self.url = url
        }

        public var repositoryURL: URL {
            url.deletingLastPathComponent().deletingLastPathComponent()
        }
    }

    /// A step of preparing a session from inputs: what the server does now,
    /// then the session.
    enum Preparation: Sendable, Equatable {
        case progress(String)
        case created(SessionInfo)
    }

    /// Creates a session from repositories (`POST /v1/volume-sessions`),
    /// reporting each slow step, such as copying the checkout from another
    /// machine. A failure after the stream opened arrives as its last frame.
    ///
    /// The caller owns `id`: a stream that ends without its last frame
    /// leaves the outcome unknown, and the same request sent again with the
    /// same id resumes that session instead of creating another.
    func createSession(
        id: String,
        from repositories: [Repository],
        issues: [GitHubIssueInput] = [],
        project: String? = nil,
        permissions: String? = nil,
        provider: String? = nil,
        model: String? = nil,
        effort: String? = nil
    ) -> AsyncThrowingStream<Preparation, Error> {
        let nonempty = { (s: String?) in s.flatMap { $0.isEmpty ? nil : $0 } }
        var body: [String: Any] = [
            "id": id,
            "inputs": Self.sessionInputs(repositories, issues: issues),
        ]
        body["project_id"] = nonempty(project)
        var settings: [String: String] = [:]
        settings["permissions"] = nonempty(permissions)
        settings["provider"] = nonempty(provider)
        settings["model"] = nonempty(model)
        settings["effort"] = nonempty(effort)
        body["settings"] = settings
        // dictionaries of strings always serialize.
        let data = (try? JSONSerialization.data(withJSONObject: body)) ?? Data()
        return AsyncThrowingStream { continuation in
            let task = Task {
                do {
                    var r = request("/v1/volume-sessions", method: "POST", body: data)
                    // unbuffered, as the event stream is; a fetch can be slow.
                    r.setValue("identity", forHTTPHeaderField: "Accept-Encoding")
                    r.timeoutInterval = 20 * 60
                    let (bytes, response) = try await streams.bytes(for: r)
                    if let http = response as? HTTPURLResponse, http.statusCode != 200 {
                        var data = Data()
                        for try await b in bytes {
                            data.append(b)
                        }
                        try Self.check(response, data)
                    }
                    var created = false
                    for try await line in bytes.lines {
                        if let step = try Self.preparation(line, id: id) {
                            if case .created = step {
                                created = true
                            }
                            continuation.yield(step)
                        }
                    }
                    // a stream cut before its last frame made no session
                    // the caller can know of.
                    continuation.finish(throwing: created ? nil : EvError(
                        status: 502, code: "unavailable", message: "The server ended before the session was ready"
                    ))
                } catch {
                    continuation.finish(throwing: error)
                }
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    static func sessionInputs(_ repositories: [Repository], issues: [GitHubIssueInput]) -> [[String: String]] {
        var inputs = repositories.map(\.input)
        var names = Set(repositories.map(\.name))
        for issue in issues {
            let stem = "issue-\(issue.number)"
            var name = stem
            var copy = 2
            while !names.insert(name).inserted {
                name = "\(stem)-\(copy)"
                copy += 1
            }
            inputs.append(["name": name, "github_issue": issue.url.absoluteString])
        }
        return inputs
    }

    /// One frame of a preparation stream; nil for pings and unknown frames.
    /// The last frame must be the session that was asked for, in a filled
    /// volume: the caller opens it and sends its first message there, so
    /// any other session is refused, as the Rust client refuses it.
    static func preparation(_ line: String, id: String) throws -> Preparation? {
        struct Frame: Decodable {
            var type: String
            var message: String?
            var code: String?
            var status: Int?
            var result: SessionInfo?
        }
        guard let frame = try? JSONDecoder().decode(Frame.self, from: Data(line.utf8)) else { return nil }
        switch frame.type {
        case "progress": return frame.message.map(Preparation.progress)
        case "result":
            guard let session = frame.result, session.id == id, session.hasVolume, session.isProvisioned else {
                throw EvError(
                    status: 502, code: "invalid_result",
                    message: "The server answered with a session that is not the one asked for, or not ready"
                )
            }
            return .created(session)
        case "error":
            throw EvError(status: frame.status ?? 500, code: frame.code ?? "", message: frame.message ?? "")
        default: return nil
        }
    }
}
