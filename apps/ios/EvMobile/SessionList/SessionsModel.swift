import EvKit
import Foundation
import Observation

@MainActor @Observable
final class SessionsModel {
    private(set) var machines: [Machine]
    @ObservationIgnored var pullDiscussions: [PullDiscussionKey: PullDiscussion] = [:]
    private(set) var sessions: [SessionInfo] = []
    /// How many of `sessions` each project has, by its name; a project
    /// with none is not in it. Counted once when the sessions change, not
    /// by each row of the library each time it is drawn, and published
    /// only when a count differs: a new order or title redraws no row.
    private(set) var projectCounts: [String: Int] = [:]
    /// How many of `sessions` each machine has, counted with the projects.
    private(set) var machineCounts: [URL: Int] = [:]
    private(set) var loaded = false
    /// Which of the machines have answered, once the first has.
    private(set) var reach = Reach.waiting
    /// Something a person did here that did not go through: an archive, a
    /// decision. Not `error`, which is the machines' reachability and is
    /// rewritten by every refresh; this stays until it is dismissed or
    /// the next action succeeds.
    var failure: ErrorText?
    /// How often the fleet's list was put in order again, for tests.
    @ObservationIgnored private(set) var arranges = 0

    enum Reach {
        /// Some machine has neither answered nor failed yet.
        case waiting
        /// Every machine failed.
        case none
        /// At least one answered, and none is still awaited.
        case some
    }

    var error: ErrorText?
    private var projectNames: [URL: [String: String]] = [:]
    private var polls = 0
    /// Each machine's last accepted sessions: a server that does not
    /// answer keeps its own, whatever the others say. A machine has one
    /// once it answered.
    private(set) var snapshots: [URL: [SessionInfo]] = [:]
    /// Per machine, the generation of the newest request started and of
    /// the newest response applied; an older response arrives too late.
    private var started: [URL: Int] = [:]
    private var accepted: [URL: Int] = [:]
    /// Servers with a read after an archive on its way; true: one more owed.
    @ObservationIgnored private var catchingUp: [URL: Bool] = [:]
    @ObservationIgnored private var openSessions = 0
    /// Bumps when a session covers the lists: an answer to a request made
    /// before that is dropped, not published beneath the session.
    @ObservationIgnored private var epoch = 0
    /// When each machine last answered; kept apart from `machines` so a
    /// poll does not redraw every view that lists them.
    @ObservationIgnored private var seen: [URL: Date] = [:]
    /// The machines that have not answered the poll's last request yet.
    @ObservationIgnored private var polling: Set<URL> = []
    /// The server's name for the list each snapshot was made from, to ask
    /// with: a server whose list is still that one sends no rows. The
    /// machines, and so their clients and credentials, are this model's
    /// for as long as it lives.
    @ObservationIgnored private var tags: [URL: String] = [:]
    /// The names each snapshot's rows were labelled with.
    @ObservationIgnored private var labelled: [URL: Labels] = [:]
    /// How many rows were labelled so far, for tests.
    @ObservationIgnored private(set) var decorated = 0

    /// Fetches one server's list, unless it is as it was at `tag`, and
    /// with `info` and `projects` who it is and what its projects are;
    /// production asks the server, tests hold responses or fail them.
    typealias Fetch = @MainActor @Sendable (
        EvClient, _ info: Bool, _ projects: Bool, _ tag: String?
    ) async throws -> Fetched
    private let fetch: Fetch

    init(clients: [EvClient], fetch: Fetch? = nil) {
        machines = clients.map { Machine(client: $0) }
        self.fetch = fetch ?? { try await Self.fetch($0, info: $1, projects: $2, tag: $3) }
    }

    /// Answers on their way from one session to another.
    var forwards: Forwards {
        if let forwarding {
            return forwarding
        }
        let made = Forwards { [unowned self] ref, pairing, command in
            guard let machine = machines.first(where: { $0.id == ref.server }) else {
                throw Forwards.Disconnected()
            }
            guard machine.client.endpoint == pairing else {
                throw Forwards.Unavailable(message: "The destination machine was paired again. Review this forward before sending.")
            }
            guard let info = machine.info else {
                throw Forwards.Unavailable(message: "The destination server's capabilities are unavailable.")
            }
            guard info.supportsSessionInputs else {
                throw Forwards.Unavailable(message: SessionModel.upgradeMessage)
            }
            try await machine.client.command(ref.id, command)
        }
        forwarding = made
        return made
    }

    @ObservationIgnored private var forwarding: Forwards?

    /// The client of exactly this server: an id means nothing on another.
    func client(for server: URL?) -> EvClient? {
        machines.first { $0.id == server }?.client
    }

    func session(_ ref: SessionRef) -> SessionInfo? {
        sessions.first { $0.ref == ref }
    }

    /// Polls every server at once and shows each answer as it arrives,
    /// so a slow machine does not hold back the others; `only` that one.
    func refresh(only: URL? = nil) async {
        let info = only == nil && polls % 10 == 0
        if only == nil {
            polls += 1
        }
        let jobs = machines.filter { only == nil || $0.id == only }.map { machine in
            let generation = started[machine.id, default: 0] + 1
            started[machine.id] = generation
            let projects = info || projectNames[machine.id] == nil
            return (machine.id, generation, machine.client, projects, tags[machine.id])
        }
        let fetch = fetch
        let epoch = epoch
        await withTaskGroup(of: (URL, Int, Result<Fetched, Error>).self) { group in
            for (id, generation, client, projects, tag) in jobs {
                group.addTask { await (id, generation, Result { try await fetch(client, info, projects, tag) }) }
            }
            for await (id, generation, result) in group {
                // a session opened while this was in flight: resting the
                // poll stops new requests, and this stops the one already
                // sent from redrawing the lists under it.
                guard epoch == self.epoch else { continue }
                apply(result, from: id, generation: generation)
            }
        }
    }

    private func apply(_ result: Result<Fetched, Error>, from id: URL, generation: Int) {
        // a poll, a pull, and a command can overlap; an answer to an older
        // request than the one shown would bring back stale rows.
        guard generation > accepted[id, default: 0], let i = machines.firstIndex(where: { $0.id == id }) else { return }
        accepted[id] = generation
        // whether this machine's sessions, as the list shows them, changed.
        var changed = false
        switch result {
        case let .success(fetched):
            // nil: the server sent no rows, and the ones kept still hold.
            if let mine = adopt(fetched, at: i) {
                changed = mine != snapshots[id]
                snapshots[id] = mine
            }
        case let .failure(error):
            // a server that did not answer keeps its last sessions.
            if let text = ErrorText(error) {
                machines[i].error = text
                machines[i].lastSeen = seen[id]
            }
        }
        // the fleet's list is filtered and sorted again only for a machine
        // whose sessions changed: most polls of most machines bring what
        // was there, and a failed one brings nothing.
        if changed {
            arranges += 1
            let next = arrange(machines.map { snapshots[$0.id] ?? [] })
            if next != sessions {
                FrameMeter.note("list")
                sessions = next
            }
            recount()
        }
        settleReach()
        loaded = true
    }

    /// What the machines' answers add up to: who failed, and who is
    /// somewhere to start a session.
    private func settleReach() {
        let failing = machines.compactMap { m in m.error.map { (name: m.name, text: $0) } }
        let said = failing.isEmpty ? nil : ErrorText(listing: failing)
        if said != error {
            error = said
        }
        // from each machine's own answer, not from there being an error:
        // one machine that answers is somewhere to start a session.
        let waits = machines.contains { $0.error == nil && snapshots[$0.id] == nil }
        let reached: Reach = failing.count == machines.count ? .none : waits ? .waiting : .some
        if reached != reach {
            reach = reached
        }
    }

    /// Follows the machines paired now, without starting over (#1541): a
    /// machine kept as it was keeps its client, its sessions and its
    /// requests, so adding one leaves the pages over the others alone.
    /// One removed takes its sessions and what was kept of it along; one
    /// paired again under another token starts over with it, and an
    /// answer to the old token, still on its way, is dropped. Returns
    /// the machines that are new or new again, to ask at once.
    @discardableResult
    func reconcile(_ clients: [EvClient]) -> [URL] {
        guard clients.map(\.endpoint) != machines.map(\.client.endpoint) else { return [] }
        let before = Dictionary(machines.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        var fresh: [URL] = []
        let next = clients.map { client in
            if let kept = before[client.endpoint.baseURL], kept.client.endpoint == client.endpoint {
                return kept
            }
            fresh.append(client.endpoint.baseURL)
            return Machine(client: client)
        }
        let staying = Set(next.map(\.id))
        let retired = before.keys.filter { !staying.contains($0) || fresh.contains($0) }
        for id in retired {
            // what it said under the old pairing, and any answer to it
            // still on its way: the generation it carries is now too old.
            accepted[id] = started[id, default: 0]
            snapshots[id] = nil
            tags[id] = nil
            labelled[id] = nil
            projectNames[id] = nil
            seen[id] = nil
        }
        machines = next
        if !retired.isEmpty {
            sessions = arrange(machines.map { snapshots[$0.id] ?? [] })
            recount()
        }
        settleReach()
        return fresh
    }

    /// Machine `i`'s name, with its port when another machine shares it.
    func label(_ i: Int) -> String {
        let name = machines[i].name
        let shared = machines.indices.contains { $0 != i && machines[$0].name == name }
        guard shared, let port = machines[i].id.port else { return name }
        return "\(name):\(port)"
    }

    /// While a finger is on the list, rows keep their places and only
    /// their contents change, so nothing jumps out from under a tap.
    var holdingOrder = false {
        didSet {
            if !holdingOrder, oldValue {
                sessions = arrange([sessions])
            }
        }
    }

    /// The sessions of `lists` the lists show, in order (see `ordered`).
    private func arrange(_ lists: [[SessionInfo]]) -> [SessionInfo] {
        Self.ordered(lists, holding: holdingOrder ? sessions : [])
    }

    /// A session came on screen, over the lists.
    func sessionOpened() {
        openSessions += 1
        epoch += 1
    }

    /// The session left: the lists are in view again, and catch up at once.
    func sessionClosed() {
        openSessions = max(0, openSessions - 1)
        if openSessions == 0 {
            Task { await refresh() }
        }
    }

    var attention: [SessionInfo] {
        sessions.filter(\.needsAttention)
    }

    var running: [SessionInfo] {
        sessions.filter(\.isAtWork)
    }

    var rest: [SessionInfo] {
        sessions.filter { !$0.needsAttention && !$0.isAtWork }
    }

    /// The projects a machine's server knows, by name.
    func projects(on server: URL?) -> [Project] {
        guard let server, let names = projectNames[server] else { return [] }
        return names.map { Project(id: $0.key, name: $0.value) }.sorted { $0.name < $1.name }
    }

    /// Every project name across machines, for grouping sessions.
    var projectNamesAcross: [String] {
        Set(projectNames.values.flatMap(\.values)).sorted()
    }

    func createProject(id: String, name: String, on server: URL) async throws -> Project {
        guard let client = client(for: server) else { throw URLError(.cannotFindHost) }
        let project = try await client.createProject(id: id, name: name)
        guard self.client(for: server) === client else { throw URLError(.cannotFindHost) }
        // a catalog read already in flight may predate the write.
        accepted[server] = started[server, default: 0]
        projectNames[server, default: [:]][project.id] = project.name
        return project
    }

    /// Decides the approval the row shows; the server refuses a stale one.
    func decide(_ s: SessionInfo, approved: Bool) async {
        guard let approval = s.approval else { return }
        await run(s, .decide(approval: approval.id, approved: approved))
    }

    /// Answers a one-query question with one of its options.
    func answer(_ s: SessionInfo, option: Int) async {
        guard let question = s.question else { return }
        await run(s, .answer(question: question.id, answers: [Reply(options: [option])]))
    }

    private func run(_ s: SessionInfo, _ command: Command) async {
        guard let client = client(for: s.server) else { return }
        do {
            try await client.commandClaiming(s.id, command)
            failure = nil
            await refresh()
        } catch {
            failure = ErrorText(error)?.of(Self.name(of: command)) ?? failure
        }
    }

    /// What a command is called where it fails.
    private static func name(of command: Command) -> String {
        switch command {
        case .interrupt: "Could not stop the turn"
        case .decide: "Could not send the decision"
        case .answer: "Could not send the answer"
        default: "That did not go through"
        }
    }

    func interrupt(_ s: SessionInfo) async {
        await run(s, .interrupt(turn: s.turn))
    }

    /// A session was archived from its own page: it leaves the lists now,
    /// and the lists ask again when the session leaves the screen (see
    /// `sessionClosed`). A problem the server reported after closing it
    /// is said here, where the person lands. `incarnation` is the one
    /// archived, when known: a replacement under the same id stays.
    func archived(_ ref: SessionRef, incarnation: String? = nil, problem: String? = nil) {
        archivedOnServer(ref, incarnation: incarnation)
        failure = problem.map { "The session was archived, with a problem: \($0)" }
    }

    /// Archives a session from its row, through the same rules as its
    /// page: a turn under way is asked about first, and only the turn
    /// agreed to is stopped. The row goes once the
    /// session is archived; nil when it was not, with `failure` saying why.
    func archive(
        _ s: SessionInfo, stoppingTurn: Bool, turn: String?, stopping children: StopChildren? = nil
    ) async -> Archived? {
        guard let client = client(for: s.server), let ref = s.ref else { return nil }
        do {
            let outcome = try await client.archive(
                s.id, stoppingTurn: stoppingTurn, turn: turn, stopping: children,
                incarnation: children?.incarnation ?? s.incarnation
            )
            switch outcome {
            case .done:
                archivedOnServer(ref, incarnation: children?.incarnation ?? s.incarnation)
                failure = nil
            case let .doneWith(problem):
                archived(ref, incarnation: children?.incarnation ?? s.incarnation, problem: problem)
            case .wouldStopTurn, .turnMoved, .childrenRunning, .replaced:
                break
            }
            return outcome
        } catch {
            failure = ErrorText(error)?.of("Could not archive the session")
            await refresh()
            return nil
        }
    }
}

// MARK: answers

extension SessionsModel {
    /// What one server answered. `sessions` is nil when its list is as it
    /// was at `tag`, the tag it was asked with: it sent no rows.
    struct Fetched: Sendable {
        var sessions: [SessionInfo]?
        var info: ServerInfo?
        var projects: [String: String]?
        /// The server's name for this state of its list, if it gives one.
        var tag: String?
    }

    /// The names a machine's rows wear: its own, as told apart from the
    /// others, and its projects'.
    fileprivate struct Labels: Equatable {
        var machine: String
        var projects: [String: String]
    }

    /// Records what server `i` said and labels its sessions with it. Nil
    /// when its sessions are as the snapshot has them: a poll brings the
    /// same list most times, and a thousand rows are then neither decoded
    /// nor labelled nor compared.
    private func adopt(_ fetched: Fetched, at i: Int) -> [SessionInfo]? {
        // each write to a machine redraws every view that lists machines,
        // so a poll writes only what changed.
        if let info = fetched.info {
            if let previous = machines[i].info,
               previous.build != info.build || previous.api != info.api
                   || Set(previous.capabilities) != Set(info.capabilities) {
                let owner = machines[i].client.cacheScope
                for (key, discussion) in pullDiscussions where key.owner == owner {
                    discussion.ownerEvidenceChanged()
                }
            }
            machines[i].info = info
        }
        let id = machines[i].id
        if let names = fetched.projects {
            projectNames[id] = names
        }
        if machines[i].error != nil {
            machines[i].error = nil
        }
        seen[id] = .now
        let labels = Labels(machine: label(i), projects: projectNames[id] ?? [:])
        let rows: [SessionInfo]
        if let sessions = fetched.sessions {
            rows = sessions
            tags[id] = fetched.tag
        } else if let kept = snapshots[id], fetched.tag == tags[id] {
            // the rows kept are the ones the server would have sent. they
            // are labelled again only when a machine or a project was
            // renamed since.
            guard labels != labelled[id] else { return nil }
            rows = kept
        } else {
            // unchanged since a list this no longer holds: an older answer
            // was shown in between, or a row was taken out here. the next
            // request asks in full.
            tags[id] = nil
            return nil
        }
        labelled[id] = labels
        decorated += rows.count
        let mine = rows.map { s in
            var s = s
            s.server = id
            s.machine = labels.machine
            s.projectName = labels.projects[s.projectID] ?? ""
            return s
        }
        machines[i].tally(mine)
        return mine
    }

    /// Archived there: no read of that server started before brings it back (#1497).
    func archivedOnServer(_ ref: SessionRef, incarnation: String? = nil) {
        accepted[ref.server] = max(accepted[ref.server, default: 0], started[ref.server, default: 0])
        remove(ref, incarnation: incarnation) // under an open session, the lists ask on its close.
        guard openSessions == 0 else { return }
        // a read on its way may have started before this archive: one more.
        guard catchingUp[ref.server] == nil else { return catchingUp[ref.server] = true }
        catchingUp[ref.server] = false
        Task {
            repeat {
                catchingUp[ref.server] = false
                guard openSessions == 0 else { break } // its close catches up.
                await refresh(only: ref.server)
            } while catchingUp[ref.server] == true
            catchingUp[ref.server] = nil
        }
    }

    /// Takes an archived session out of the lists before its machine says
    /// so, from wherever it was archived: from the rows and their counts,
    /// and from its machine's snapshot, so another machine's answer does
    /// not bring it back first. That is no longer the list the server
    /// named: an answer of "unchanged" would keep the session out though
    /// the archive failed. A row of another incarnation is a replacement
    /// made since, and stays, with the list as the server named it (#1565).
    private func remove(_ ref: SessionRef, incarnation: String?) {
        let before = (sessions.count, snapshots[ref.server]?.count)
        sessions.removeAll { $0.server == ref.server && $0.isArchived(ref.id, incarnation) }
        snapshots[ref.server]?.removeAll { $0.isArchived(ref.id, incarnation) }
        guard (sessions.count, snapshots[ref.server]?.count) != before else { return }
        tags[ref.server] = nil
        recount()
        if let i = machines.firstIndex(where: { $0.id == ref.server }) {
            machines[i].tally(sessions.filter { $0.server == ref.server })
        }
    }

    /// Counts the sessions shown by project, in one pass, after a change
    /// of which sessions there are or of a name they wear.
    private func recount() {
        let counts = sessions.countsByProject()
        if counts != projectCounts {
            projectCounts = counts
        }
        let byMachine = Dictionary(sessions.compactMap { $0.server.map { ($0, 1) } }, uniquingKeysWith: +)
        if byMachine != machineCounts {
            machineCounts = byMachine
        }
    }

    fileprivate nonisolated static func fetch(
        _ client: EvClient,
        info: Bool,
        projects: Bool,
        tag: String?
    ) async throws -> Fetched {
        async let list = client.sessions(unless: tag)
        let info = info ? try? await client.info() : nil
        var names: [String: String]?
        if projects, let list = try? await client.projects() {
            names = Dictionary(list.map { ($0.id, $0.name) }, uniquingKeysWith: { a, _ in a })
        }
        let listed = try await list
        return Fetched(sessions: listed.sessions, info: info, projects: names, tag: listed.tag)
    }
}

// MARK: polling

extension SessionsModel {
    /// One request of the poll to one machine.
    private struct Poll: Sendable {
        var id: URL
        var generation: Int
        var client: EvClient
        var info: Bool
        var projects: Bool
        var tag: String?
        var epoch: Int
    }

    /// Polls while the list shows; the list route is cheap and has no
    /// stream. Each machine is asked on its own: every three seconds,
    /// each one that answered its last request is asked again. A machine
    /// that takes half a minute to answer, or to fail, delays only its
    /// own next request, and has one request out at a time.
    ///
    /// `pause` is the wait between two rounds; tests end it by hand.
    func poll(pause: @MainActor @Sendable () async -> Void = { try? await Task.sleep(for: .seconds(3)) }) async {
        // the requests end with the poll: the group cancels and awaits them.
        await withDiscardingTaskGroup { group in
            while !Task.isCancelled {
                // an open session follows its own stream and hides the
                // lists. polling under it would publish its changing entry
                // every few seconds and redraw the lists beneath, dropping
                // frames of the answer on screen.
                if openSessions == 0 || !loaded {
                    for poll in duePolls() {
                        group.addTask { await self.answer(poll) }
                    }
                }
                await pause()
            }
        }
    }

    /// A request for each machine that is not still answering one.
    private func duePolls() -> [Poll] {
        let info = polls % 10 == 0
        polls += 1
        return machines.filter { !polling.contains($0.id) }.map { machine in
            polling.insert(machine.id)
            let generation = started[machine.id, default: 0] + 1
            started[machine.id] = generation
            // a machine that was busy on the rounds that ask who it is.
            let info = info || machine.info == nil
            return Poll(
                id: machine.id, generation: generation, client: machine.client, info: info,
                // the projects are asked with who it is: a project renamed
                // or made there is learned while its list stays the same.
                projects: info || projectNames[machine.id] == nil, tag: tags[machine.id], epoch: epoch
            )
        }
    }

    private func answer(_ poll: Poll) async {
        let result = await Result { try await fetch(poll.client, poll.info, poll.projects, poll.tag) }
        polling.remove(poll.id)
        // the lists left the screen and the request was cancelled, which
        // says nothing of the machine. or a session opened while this was
        // in flight: resting the poll stops new requests, and this stops
        // the one already sent from redrawing the lists under it.
        guard !Task.isCancelled, poll.epoch == epoch else { return }
        apply(result, from: poll.id, generation: poll.generation)
    }
}
