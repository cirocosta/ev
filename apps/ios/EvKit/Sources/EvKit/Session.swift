import Foundation

/// The session entry of `GET /v1/sessions`, mirroring `SessionInfo` in
/// crates/ev-client/src/bodies.rs; only the fields the app shows.
public struct SessionInfo: Decodable, Identifiable, Hashable, Sendable {
    public var id: String
    public var cwd: String
    public var title: String
    /// `idle`, `running`, `approval`, `question`, `provisioning`, or `closed`.
    public var status: String
    public var created: String
    public var updated: String
    /// `updated`, parsed once: lists sort and label by it on every render.
    public var updatedDate: Date?
    public var controller: String
    public var repo: String
    public var provider: String
    public var model: String
    public var effort: String
    public var permissions: String
    public var turn: String
    public var activity: String
    public var lastSeq: UInt64
    public var queued: Int
    public var meta: Meta?
    public var label: Label?
    public var parent: Parent?
    public var archived: Bool
    public var approval: Approval?
    public var question: Question?
    public var projectID: String
    /// A chat in a server-allocated directory rather than a checkout.
    public var general: Bool
    /// The name of `projectID`, which the session list fills in from
    /// `GET /v1/projects`.
    public var projectName = ""

    public struct Meta: Decodable, Hashable, Sendable {
        public var title: String?
        public var description: String?
        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            title = Self.text(c, .title)
            description = Self.text(c, .description)
        }

        /// a person's title is an object with `text`; older servers sent a
        /// bare string.
        private static func text(_ c: KeyedDecodingContainer<CodingKeys>, _ key: CodingKeys) -> String? {
            if let s = try? c.decodeIfPresent(String.self, forKey: key) {
                return s
            }
            struct Edit: Decodable { var text: String? }
            return (try? c.decodeIfPresent(Edit.self, forKey: key))?.text
        }

        enum CodingKeys: String, CodingKey { case title, description }
    }

    public struct Label: Decodable, Hashable, Sendable {
        public var title: String
        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            title = c.lenient(.title, "")
        }

        enum CodingKeys: String, CodingKey { case title }
    }

    public struct Parent: Decodable, Hashable, Sendable {
        public var id: String
        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            id = c.lenient(.id, "")
        }

        enum CodingKeys: String, CodingKey { case id }
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        cwd = c.lenient(.cwd, "")
        title = c.lenient(.title, "")
        status = c.lenient(.status, "")
        created = c.lenient(.created, "")
        updated = c.lenient(.updated, "")
        updatedDate = EvTime.parse(updated)
        controller = c.lenient(.controller, "")
        repo = c.lenient(.repo, "")
        provider = c.lenient(.provider, "")
        model = c.lenient(.model, "")
        effort = c.lenient(.effort, "")
        permissions = c.lenient(.permissions, "")
        turn = c.lenient(.turn, "")
        activity = c.lenient(.activity, "")
        lastSeq = c.lenient(.lastSeq, 0)
        queued = c.lenient(.queued, 0)
        meta = c.lenient(.meta, nil)
        label = c.lenient(.label, nil)
        parent = c.lenient(.parent, nil)
        archived = (try? c.decodeNil(forKey: .archive)) == false
        approval = c.lenient(.approval, nil)
        question = c.lenient(.question, nil)
        projectID = c.lenient(.projectID, "")
        general = c.lenient(.general, false)
    }

    enum CodingKeys: String, CodingKey {
        case id, cwd, title, status, created, updated, controller, repo, provider, model, effort
        case permissions, turn, activity, queued, meta, label, parent, archive, approval, question
        case general
        case lastSeq = "last_seq"
        case projectID = "project_id"
    }

    /// A person's title, else the label's, else the start of the first input.
    public var displayTitle: String {
        for t in [meta?.title, label?.title, title] {
            if let t, !t.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                return t
            }
        }
        return "New session"
    }

    /// Where the session works: its project, else its repo, else the last
    /// path component of its directory. A general chat's directory is a
    /// hash, which says nothing.
    public var place: String {
        if !projectName.isEmpty {
            return projectName
        }
        if !repo.isEmpty, let last = repo.split(separator: "/").last {
            return String(last)
        }
        return general ? "Chat" : URL(fileURLWithPath: cwd).lastPathComponent
    }


    public var needsAttention: Bool {
        status == "approval" || status == "question"
    }
}

/// `GET /v1/info`.
public struct ServerInfo: Decodable, Sendable {
    public var api: Int
    public var build: String
    public var name: String
    public var defaults: Defaults
    public var host: Host?

    public struct Defaults: Decodable, Sendable {
        public var provider: String
        public var model: String
        public var effort: String
        public var permissions: String
        public init() {
            provider = ""
            model = ""
            effort = ""
            permissions = ""
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            provider = c.lenient(.provider, "")
            model = c.lenient(.model, "")
            effort = c.lenient(.effort, "")
            permissions = c.lenient(.permissions, "")
        }

        enum CodingKeys: String, CodingKey { case provider, model, effort, permissions }
    }

    public struct Host: Decodable, Sendable {
        public var os: String
        public var dir: String
        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            os = c.lenient(.os, "")
            dir = c.lenient(.dir, "")
        }

        enum CodingKeys: String, CodingKey { case os, dir }
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        api = c.lenient(.api, 0)
        build = c.lenient(.build, "")
        name = c.lenient(.name, "")
        defaults = c.lenient(.defaults, Defaults())
        host = c.lenient(.host, nil)
    }

    enum CodingKeys: String, CodingKey { case api, build, name, defaults, host }
}

/// One entry of `GET /v1/projects`.
public struct Project: Decodable, Identifiable, Hashable, Sendable {
    public var id: String
    public var name: String
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(.id, "")
        name = c.lenient(.name, "")
    }

    enum CodingKeys: String, CodingKey { case id, name }
}
