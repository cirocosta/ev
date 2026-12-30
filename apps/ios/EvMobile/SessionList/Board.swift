import EvKit
import SwiftUI

/// Which sessions a list shows: all of them, the ones with a label or
/// with none, or the ones on one machine.
enum Scope: Hashable {
    case all
    /// By the label's id; the name it had is the list's title.
    case label(SessionLabel)
    case unlabeled
    case machine(URL)

    var label: SessionLabel? {
        if case let .label(label) = self {
            label
        } else {
            nil
        }
    }
}

/// Where a navigation goes.
enum Route: Hashable {
    case sessions(Scope)
    /// A machine's assistant.
    case assistant(URL)
    /// The new session page, its defaults from where it was opened.
    case new(Scope)
    /// The new session page with an input and an optional starting draft.
    case prepared(URL, EvClient.Repository, draft: String?, issues: [EvClient.GitHubIssueInput] = [])

    /// The route is a new session page, which a widget launch leaves as
    /// it is, with its draft.
    var composes: Bool {
        switch self {
        case .sessions, .assistant: false
        case .new, .prepared: true
        }
    }

    /// How the page opens when the route is pushed, given the opening a
    /// launch left pending. A capture request belongs to the launch that
    /// asked for it, which leads to the new session page: a page started
    /// from a GitHub item begins typing.
    func opening(pending: Launch.Opening) -> Launch.Opening {
        switch self {
        case .prepared: .typing
        case .sessions, .assistant, .new: pending
        }
    }
}

/// A session just started from the new session page, with the message
/// that started it, which the session sends.
struct Started: Hashable {
    let ref: SessionRef
    let message: String
    /// The id its message is kept under until the server has it.
    var input = ""
    /// The message's images, already uploaded to the session (#1568).
    var attachments: [Attachment] = []
    /// The starting server has already enabled Plan mode.
    var planning = false
    /// Started to talk to, with no message: its room starts as it opens.
    var live = false
    /// The pairing it was sent on (#1691): see `opening(on:)` and
    /// `StartPairing`.
    var pairing: Endpoint?
    var incarnation: String?
    var planningReceipt: SessionModel.PlanningReceipt?
    var recovers = false

    /// What a page made with `endpoint`'s client sends and opens by
    /// itself: the start's message and its room, on the pairing that
    /// started it. A page made again for another pairing at the same
    /// address resumes as any session does: nothing is sent again, and
    /// no microphone opens.
    func opening(on endpoint: Endpoint) -> Started {
        guard endpoint != pairing else { return self }
        return Started(ref: ref, message: "", pairing: pairing)
    }
}

/// The app's navigation, as the mac app thinks of it: starting a session
/// is home; back leads to all sessions and then to the library of
/// labels and machines, where machines are only where things run.
struct Board: View {
    @State private var model: SessionsModel
    @State private var path = NavigationPath()
    /// What waits on the person in sessions other than the one on screen.
    @State private var alerts = Alerts()
    @Environment(AppModel.self) private var app
    @Environment(\.scenePhase) private var phase
    /// How a link asked the new session page to open: it starts listening,
    /// or a session to talk to.
    @State private var opening = Launch.Opening.typing
    /// The new session page is the one on screen.
    @State private var composing = false
    /// Shared pictures already offered: a share left waiting for room
    /// does not push another page at every return to the app.
    @State private var surfacedShares: Set<URL> = []

    init(clients: [EvClient]) {
        _model = State(initialValue: SessionsModel(clients: clients))
    }

    var body: some View {
        NavigationStack(path: $path) {
            Library(model: model, showSessions: { path.append(Route.sessions(.all)) }, open: { path.append($0) })
                .navigationDestination(for: Route.self) { route in
                    destination(route)
                        .onAppear {
                            if route.composes {
                                composing = true
                            }
                        }
                        .onDisappear {
                            if route.composes {
                                composing = false
                            }
                        }
                }
                .navigationDestination(for: GitHubRoute.self) { route in
                    on(route.server) { _ in
                        GitHubDestination(
                            route: route, model: model, open: { path.append($0) },
                            start: { server, input, draft, issues in
                                let page = Route.prepared(server, input, draft: draft, issues: issues)
                                opening = page.opening(pending: opening)
                                path.append(page)
                            }
                        )
                    }
                }
                .navigationDestination(for: Started.self) { started in
                    on(started.ref.server) { client in
                        let once = started.opening(on: client.endpoint)
                        SessionView(
                            sessions: model, client: client, id: started.ref.id, initial: model.session(started.ref),
                            first: once.message, firstID: once.input, firstAttachments: once.attachments,
                            planning: once.planning, live: once.live, recovers: once.recovers,
                            firstIncarnation: once.incarnation,
                            firstPlanningReceipt: once.planningReceipt
                        )
                        .onAppear { opened(started.ref) }
                        .onDisappear { closed(started.ref) }
                    }
                }
                .navigationDestination(for: JiraRoute.self) { route in
                    switch route {
                    case let .mine(server):
                        on(server) { JiraMine(client: $0) }
                    case let .issue(server, key):
                        on(server) { JiraIssuePage(client: $0, key: key) }
                    }
                }
                .navigationDestination(for: ChapterVisit.self) { visit in
                    on(visit.to.server) { client in
                        // it can end too, so it follows as the first page does.
                        assistant(client, known: nil, visiting: visit)
                            .environment(\.coveredChapter, visit.covered(on: client.endpoint))
                    }
                }
                .navigationDestination(for: SessionRef.self) { ref in
                    on(ref.server) { client in
                        ChapterPage(
                            client: client, id: ref.id, initial: model.session(ref),
                            visit: { path.append($0) },
                            page: { id, initial, draft in
                                // a start the app ended before it sent: sent now (#1566).
                                page(
                                    SessionRef(server: ref.server, id: id), client: client, initial: initial,
                                    draft: draft
                                )
                            }
                        )
                    }
                }
        }
        .alertBanner(alerts, machines: model.machines) { app.arrive(.session($0)) }
        // only while the app is in front: a stream held in the background
        // is cut by the system anyway, and following again brings a
        // snapshot that raises only what is new. one stream per machine,
        // so pairing another starts only its own.
        .background {
            if phase == .active {
                ForEach(model.verifiedMachines) { machine in
                    Color.clear.task(id: machine.client.endpoint) { await alerts.follow(machine.client) }
                }
            }
        }
        // the machines paired change under the pages, which stay: only
        // the machine added, removed or paired again is touched (#1541).
        .onChange(of: app.endpoints, initial: true) {
            for server in model.reconcile(app.clients) {
                Task { await model.refresh(only: server) }
            }
            // question links belong to a pairing even before it responds.
            alerts.retain(model.machines.map(\.client.endpoint))
        }
        .onChange(of: model.verifiedMachines.map(\.client.endpoint)) { before, after in
            for endpoint in before where !after.contains(endpoint) {
                alerts.stopFollowing(endpoint)
            }
        }
        // a session reaches the others through it, to hand them an answer.
        .environment(model)
        // and a link asks its page to open what it waits on through this.
        .environment(alerts)
        // and can open another over itself, as its own fork.
        .environment(\.openSession) { path.append($0) }
        // and a reply's link to an issue or pull request opens its page.
        .environment(\.openGitHub) { path.append($0) }
        .task { await model.poll() }
        // back from sharing pictures to ev (#1777): New Session offers them,
        // unsent. a launch opens on that page already.
        .onChange(of: phase) { before, now in
            guard before == .background, now == .active else { return }
            Task { await surfaceShares() }
        }
        .onChange(of: app.launch, initial: true) {
            guard let launch = app.takeLaunch() else { return }
            if case let .session(link) = launch {
                go(to: link)
                return
            }
            if case let .new(asked) = launch {
                opening = asked
                // already there, perhaps with a draft: it stays as it is.
                if composing {
                    return
                }
            }
            // whatever else is open gives way: the widget is a fresh start.
            var next = NavigationPath()
            next.append(Route.sessions(.all))
            if case .new = launch {
                next.append(Route.new(.all))
            }
            path = next
        }
        .onAppear {
            guard path.isEmpty else { return }
            path.append(Route.sessions(.all))
            // a measurement of the list stays on the list.
            if !FrameMeter.listScrolls {
                path.append(Route.new(.all))
            }
            // for development: open a session of the first server at launch.
            if let id = ProcessInfo.processInfo.environment["EV_OPEN"], let first = model.machines.first {
                path.append(SessionRef(server: first.id, id: id))
            }
        }
    }

    /// Opens New Session over the page on screen when pictures shared
    /// to ev wait that no page has taken; back returns to where it was.
    private func surfaceShares() async {
        let waiting = await ShareIntake().available()
        guard !composing, waiting.contains(where: { !surfacedShares.contains($0) }) else { return }
        surfacedShares.formUnion(waiting)
        if path.isEmpty {
            path.append(Route.sessions(.all))
        }
        path.append(Route.new(.all))
    }

    /// A page of one machine's, made with its client: made again when
    /// the machine is paired again under another token, and said to be
    /// gone, not blank, once it is removed.
    @ViewBuilder
    private func on(_ server: URL, @ViewBuilder page: (EvClient) -> some View) -> some View {
        if let machine = model.machines.first(where: { $0.id == server }) {
            if machine.isCompatible {
                page(machine.client).id(machine.client.endpoint)
            } else if let error = machine.error {
                ContentUnavailableView(
                    "Machine Unavailable", systemImage: "desktopcomputer",
                    description: Text(error.summary)
                )
            } else {
                ProgressView("Connecting to \(machine.name)")
            }
        } else {
            ContentUnavailableView(
                "Machine Removed", systemImage: "desktopcomputer",
                description: Text("This page was on a machine no longer paired here. Add the machine again to return.")
            )
        }
    }

    private func page(_ ref: SessionRef, client: EvClient, initial: SessionInfo?, draft: String = "") -> some View {
        SessionView(sessions: model, client: client, id: ref.id, initial: initial, recovers: true, draft: draft)
            .onAppear { opened(ref) }
            .onDisappear { closed(ref) }
    }

    private func assistant(_ client: EvClient, known: SessionInfo?, visiting: ChapterVisit? = nil) -> some View {
        AssistantPage(
            client: client,
            known: known,
            visiting: visiting,
            visit: { path.append($0) },
            page: { id, initial, draft in
                page(
                    SessionRef(server: client.endpoint.baseURL, id: id), client: client, initial: initial,
                    draft: draft
                )
            }
        )
    }

    private func opened(_ ref: SessionRef) {
        model.sessionOpened()
        alerts.appeared(ref)
    }

    private func closed(_ ref: SessionRef) {
        model.sessionClosed()
        alerts.disappeared(ref)
    }

    /// Opens a session from a link or a banner, over whatever is open, so
    /// back returns to it with its draft. A session already on screen
    /// stays, and is only asked to open what the link names.
    private func go(to link: SessionLink) {
        let ref = SessionRef(server: link.server, id: link.id)
        guard model.client(for: ref.server) != nil else {
            // a machine no longer paired here: its sessions are not either.
            path = NavigationPath([Route.sessions(.all)])
            return
        }
        alerts.ask(link)
        guard alerts.onScreen != ref else { return }
        if path.isEmpty {
            path.append(Route.sessions(.all))
        }
        path.append(ref)
    }

    @ViewBuilder
    private func destination(_ route: Route) -> some View {
        switch route {
        case let .sessions(scope):
            SessionsView(model: model, scope: scope, new: { path.append(Route.new(scope)) })
        case let .assistant(server):
            on(server) { assistant($0, known: model.assistantSessions[server]) }
        case let .new(scope):
            NewSessionView(
                opening: $opening,
                model: model, scope: scope,
                // the page stays beneath: back returns to it.
                open: { path.append($0) },
                showSessions: { path.removeLast() }
            )
        case let .prepared(server, input, draft, issues):
            NewSessionView(
                opening: $opening,
                model: model, scope: .machine(server),
                open: { path.append($0) },
                showSessions: { path.removeLast() },
                preset: input, prefill: draft, issues: issues
            )
        }
    }
}
