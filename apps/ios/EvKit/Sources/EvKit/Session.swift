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
    /// `created`, parsed once, for the same reason.
    public var createdDate: Date?
    public var controller: String
    public var repo: String
    public var provider: String
    public var model: String
    public var effort: String
    public var permissions: String
    public var turn: String
    /// This life of the session, as the server names it: an archive that
    /// stops subagents names it to be sure it is this one.
    public var incarnation: String
    public var activity: String
    public var lastSeq: UInt64
    public var queued: Int
    public var meta: Meta?
    public var label: Label?
    public var ended: Ended?
    public var parent: Parent?
    public var archived: Bool
    public var approval: Approval?
    public var question: Question?
    /// A question the turn did not stop for, which still waits for a reply.
    public var waitingQuestion: WaitingQuestion?
    /// The revision of a plan presented in Plan mode that waits for
    /// review; empty when none does. The server lists it only while no
    /// turn runs.
    public var proposal: String
    /// The inputs of a session that works in a volume of its own, by the
    /// directory each has there; empty for a session in a plain directory.
    public var inputs: [String]
    /// The session works in a volume of its own.
    public var hasVolume: Bool
    /// The volume is filled and the session can run; false while the
    /// server still prepares it.
    public var isProvisioned: Bool
    /// Why the last attempt to set the workspace up failed, while it is
    /// not ready (#1444). The status stays `provisioning`, and the same
    /// session is retried by its id; a successful setup clears it.
    public var setupError: SetupError?
    public var projectID: String
    /// A chat in a server-allocated directory rather than a checkout.
    public var general: Bool
    /// Set on a chapter of the server's assistant: the one conversation
    /// each server keeps open.
    public var assistant: Assistant?
    /// How the session's goal stands, as the server names it (`working`,
    /// `paused`, `blocked`, `complete`, ...); empty with no goal.
    public var goal: String
    /// The names a person groups it under, in the order they are read, and
    /// the revision an edit of them is checked against.
    public var labels: [SessionLabel]
    public var labelRevision: UInt64
    /// The name of `projectID`, which the session list fills in from
    /// `GET /v1/projects`.
    public var projectName = ""
    /// The server that runs the session and its machine's name, which a
    /// list over several servers fills in.
    public var server: URL?
    public var machine = ""

    public struct Assistant: Decodable, Hashable, Sendable {
        /// What a person called it in a chapter before this one.
        public var title: String
        /// The session of the chapter before this one.
        public var previous: String?
        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            title = c.lenient(.title, "")
            previous = c.lenient(.previous, nil)
        }

        enum CodingKeys: String, CodingKey { case title, previous }
    }

    public struct Meta: Decodable, Hashable, Sendable {
        public var title: String?
        public var description: String?
        /// The seq of the record that last set or cleared the title, 0
        /// when none did: what a rename is checked against.
        public var titleRevision: UInt64
        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            title = Self.text(c, .title)
            description = Self.text(c, .description)
            titleRevision = c.lenient(.titleRevision, 0)
        }

        /// a person's title is an object with `text`.
        private static func text(_ c: KeyedDecodingContainer<CodingKeys>, _ key: CodingKeys) -> String? {
            struct Edit: Decodable { var text: String? }
            return (try? c.decodeIfPresent(Edit.self, forKey: key))?.text
        }

        enum CodingKeys: String, CodingKey {
            case title, description
            case titleRevision = "title_revision"
        }
    }

    /// What the server's observer says of the session, in words.
    public struct Label: Decodable, Hashable, Sendable {
        public var title: String
        /// `working`, `waiting`, `done`, or `blocked`.
        public var state: String
        /// Where the session stands, in a sentence or two; the server
        /// leaves it out when it has nothing to brief.
        public var briefing: String
        /// What the session did, in a paragraph.
        public var summary: String
        /// What it needs next, when it needs something.
        public var next: String
        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            title = c.lenient(.title, "")
            state = c.lenient(.state, "")
            briefing = c.lenient(.briefing, "")
            summary = c.lenient(.summary, "")
            next = c.lenient(.next, "")
        }

        enum CodingKeys: String, CodingKey { case title, state, briefing, summary, next }
    }

    /// Whether the session's last turn ended well within `day`: not that
    /// something about it changed then, such as a setting. The day's
    /// bounds come from the calendar once for a whole list, not per row.
    public func finished(within day: Range<Date>) -> Bool {
        guard let ended, ended.status == "done", let date = ended.date else { return false }
        return day.contains(date)
    }

    /// How the last finished turn ended.
    public struct Ended: Decodable, Hashable, Sendable {
        /// `done`, `error`, or `interrupted`.
        public var status: String
        public var error: String
        /// When it ended, parsed once.
        public var date: Date?
        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            status = c.lenient(.status, "")
            error = c.lenient(.error, "")
            date = EvTime.parse(c.lenient(.time, ""))
        }

        enum CodingKeys: String, CodingKey { case status, error, time }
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
        createdDate = EvTime.parse(created)
        controller = c.lenient(.controller, "")
        repo = c.lenient(.repo, "")
        provider = c.lenient(.provider, "")
        model = c.lenient(.model, "")
        effort = c.lenient(.effort, "")
        permissions = c.lenient(.permissions, "")
        turn = c.lenient(.turn, "")
        incarnation = c.lenient(.incarnation, "")
        activity = c.lenient(.activity, "")
        lastSeq = c.lenient(.lastSeq, 0)
        queued = c.lenient(.queued, 0)
        meta = c.lenient(.meta, nil)
        label = c.lenient(.label, nil)
        ended = c.lenient(.ended, nil)
        parent = c.lenient(.parent, nil)
        archived = (try? c.decodeNil(forKey: .archive)) == false
        approval = c.lenient(.approval, nil)
        question = c.lenient(.question, nil)
        waitingQuestion = c.lenient(.waitingQuestion, nil)
        struct Proposal: Decodable { var version: String }
        proposal = c.lenient(.proposal, Proposal?.none)?.version ?? ""
        projectID = c.lenient(.projectID, "")
        general = c.lenient(.general, false)
        assistant = c.lenient(.assistant, nil)
        goal = c.lenient(.goal, Standing()).status ?? ""
        labels = c.lenient(.labels, [SessionLabel]()).byName
        labelRevision = c.lenient(.labelRevision, 0)
        struct Volume: Decodable {
            struct Input: Decodable { var name: String }
            var inputs: [Input]
        }
        let volume = c.lenient(.volume, Volume?.none)
        inputs = volume?.inputs.map(\.name) ?? []
        hasVolume = volume != nil
        let provisioning = c.lenient(.provisioning, Provisioning?.none)
        isProvisioned = provisioning?.ready ?? false
        setupError = provisioning?.ready == false ? provisioning?.error : nil
    }

    /// A managed workspace's setup: done or not, and the last attempt's
    /// failure.
    private struct Provisioning: Decodable {
        var ready: Bool
        var error: SetupError?

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            ready = try c.decode(Bool.self, forKey: .ready)
            // an older server's general error is a bare message.
            error = c.lenient(.error, SetupError?.none)
                ?? c.lenient(.error, String?.none).map { SetupError(code: nil, message: $0) }
        }

        enum CodingKeys: String, CodingKey { case ready, error }
    }

    /// The part of a goal the list shows.
    private struct Standing: Decodable {
        var status: String?
    }

    enum CodingKeys: String, CodingKey {
        case id, cwd, title, status, created, updated, controller, repo, provider, model, effort
        case permissions, turn, activity, queued, meta, label, parent, archive, approval, question
        case proposal
        case general, assistant, volume, provisioning, ended, goal, incarnation, labels
        case labelRevision = "label_revision"
        case lastSeq = "last_seq"
        case projectID = "project_id"
        case waitingQuestion = "waiting_question"
    }

    /// A person's title, else the label's, else the start of the first input.
    public var displayTitle: String {
        if let assistant {
            // by its name, not by what it was last asked: it goes on. a
            // name set or removed here replaces an earlier chapter's.
            let kept = (meta?.titleRevision ?? 0) > 0 ? "" : assistant.title
            let names = [meta?.title ?? "", kept].map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            return names.first { !$0.isEmpty } ?? "Assistant"
        }
        for t in [meta?.title, label?.title, title] {
            if let t, !t.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                return t
            }
        }
        return "New session"
    }

    /// Where the session works: its project, else its repo, else its
    /// inputs, else the last path component of its directory. A general
    /// chat's directory is a hash and a volume's is `data`, which say
    /// nothing.
    public var place: String {
        if !projectName.isEmpty {
            return projectName
        }
        if !repo.isEmpty, let last = repo.split(separator: "/").last {
            return String(last)
        }
        if !inputs.isEmpty {
            return inputs.joined(separator: ", ")
        }
        return general ? "Chat" : URL(fileURLWithPath: cwd).lastPathComponent
    }

    public var needsAttention: Bool {
        status == "approval" || status == "question" || planReady || questionWaits
    }

    /// A question waits that no turn stopped for: the session itself can
    /// be at rest or at work. A closed session takes no reply.
    public var questionWaits: Bool {
        waitingQuestion != nil && status != "closed"
    }

    /// The questions that wait beside the conversation, by the oldest.
    public struct WaitingQuestion: Decodable, Hashable, Sendable {
        public var count: Int
        public var text: String

        public init(count: Int, text: String) {
            self.count = count
            self.text = text
        }
    }

    /// A presented plan waits for the person to review it.
    public var planReady: Bool {
        status == "idle" && !proposal.isEmpty
    }

    /// Whether the session is busy: running a turn, or preparing its
    /// volume to. What the app calls running, in every list and count.
    /// A setup whose last attempt failed is not under way: nothing says
    /// it is being tried again (#1444).
    public var isAtWork: Bool {
        status == "running" || (status == "provisioning" && setupError == nil)
    }

    /// The last setup attempt's failure: a code to tell kinds apart, such
    /// as `pool_capacity` when no MicroVM slot was free, and the message.
    public struct SetupError: Decodable, Hashable, Sendable {
        public var code: String?
        public var message: String

        public init(code: String?, message: String) {
            self.code = code
            self.message = message
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            code = c.lenient(.code, String?.none)
            message = c.lenient(.message, "")
        }

        enum CodingKeys: String, CodingKey { case code, message }
    }

    /// Why a session at rest did not finish its work, in words for a row:
    /// its last turn failed, or it says it cannot go on. Nil for a session
    /// at work, one that waits on an answer, and one that is done.
    public var setback: Setback? {
        if status == "provisioning", let setupError {
            return .setupFailed(setupError.message)
        }
        guard status == "idle" else { return nil }
        if let ended, ended.status == "error" {
            // the first line: a provider's error can run to a paragraph.
            let line = ended.error.split(whereSeparator: \.isNewline).first.map(String.init) ?? ""
            return .failed(line)
        }
        if let label, label.state == "blocked" {
            return .blocked(label.next.isEmpty ? label.briefing : label.next)
        }
        return nil
    }

    public enum Setback: Equatable, Sendable {
        case failed(String)
        case blocked(String)
        /// The last attempt to set the workspace up failed.
        case setupFailed(String)
    }
}

/// `GET /v1/info`.
public struct ServerInfo: Decodable, Sendable {
    public var api: Int
    public var build: String
    public var name: String
    public var defaults: Defaults
    public var host: Host?
    /// What the server speaks beyond the API version.
    public var capabilities: [String]

    /// Whether the server keeps an assistant.
    public var hasAssistant: Bool {
        capabilities.contains("assistant-v1")
    }

    /// Whether the server keeps labels on sessions, and takes edits of them.
    public var hasSessionLabels: Bool {
        capabilities.contains("session-labels-v1")
    }

    /// Whether guarded session writes are supported by this API version.
    public var supportsSessionInputs: Bool {
        api == evAPIVersion && capabilities.contains("session-inputs-v3")
    }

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

    /// The machine the server runs on, for its card.
    public struct Host: Decodable, Sendable {
        public var os: String
        public var arch: String
        public var dir: String
        public var cpus: Int
        /// The one-minute load average.
        public var load1: Double
        public var memAvailable: Int64
        public var memTotal: Int64
        public var diskAvailable: Int64
        public var diskTotal: Int64

        /// How busy the processors are, 0 to 1, from load over cores.
        public var cpuPressure: Double {
            cpus > 0 ? min(1, load1 / Double(cpus)) : 0
        }

        public var memoryUsed: Double {
            memTotal > 0 ? 1 - Double(memAvailable) / Double(memTotal) : 0
        }

        public var diskUsed: Double {
            diskTotal > 0 ? 1 - Double(diskAvailable) / Double(diskTotal) : 0
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            os = c.lenient(.os, "")
            arch = c.lenient(.arch, "")
            dir = c.lenient(.dir, "")
            cpus = c.lenient(.cpus, 0)
            load1 = c.lenient(.load1, 0)
            memAvailable = c.lenient(.memAvailable, 0)
            memTotal = c.lenient(.memTotal, 0)
            let disk = c.lenient(.disk, Disk())
            diskAvailable = disk.available
            diskTotal = disk.total
        }

        struct Disk: Decodable {
            var available: Int64 = 0
            var total: Int64 = 0
        }

        enum CodingKeys: String, CodingKey {
            case os, arch, dir, cpus, load1, disk
            case memAvailable = "mem_available"
            case memTotal = "mem_total"
        }
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        api = c.lenient(.api, 0)
        build = c.lenient(.build, "")
        name = c.lenient(.name, "")
        defaults = c.lenient(.defaults, Defaults())
        host = c.lenient(.host, nil)
        capabilities = c.lenient(.capabilities, [])
    }

    enum CodingKeys: String, CodingKey { case api, build, name, defaults, host, capabilities }
}

public extension Sequence<SessionInfo> {
    /// How many of the sessions each project has, by the name the project
    /// shows under: one pass over the sessions, for a list that shows a
    /// number beside each of many projects. Projects that share a name,
    /// as one project on two machines does, are counted together; a name
    /// with no session is not in the answer.
    func countsByProject() -> [String: Int] {
        reduce(into: [:]) { $0[$1.projectName, default: 0] += 1 }
    }
}

/// One entry of `GET /v1/projects`.
public struct Project: Decodable, Identifiable, Hashable, Sendable {
    public var id: String
    public var name: String

    public init(id: String, name: String) {
        self.id = id
        self.name = name
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(.id, "")
        name = c.lenient(.name, "")
    }

    enum CodingKeys: String, CodingKey { case id, name }
}
