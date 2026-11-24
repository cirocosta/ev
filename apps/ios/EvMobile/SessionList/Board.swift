import EvKit
import SwiftUI

/// Which sessions a list shows: all of them, one project's, or the ones
/// on one machine.
enum Scope: Hashable {
    case all
    case project(String)
    case machine(URL)
}

/// Where a navigation goes.
enum Route: Hashable {
    case sessions(Scope)
    /// The new session page, its defaults from where it was opened.
    case new(Scope)
    /// The new session page on a machine, with a pull request as its input.
    case pull(URL, String)

    /// The route is a new session page, which a widget launch leaves as
    /// it is, with its draft.
    var composes: Bool {
        switch self {
        case .sessions: false
        case .new, .pull: true
        }
    }

    /// How the page opens when the route is pushed, given the opening a
    /// launch left pending. A capture request belongs to the launch that
    /// asked for it, which leads to the new session page: a page started
    /// from a pull request begins typing.
    func opening(pending: Launch.Opening) -> Launch.Opening {
        switch self {
        case .pull: .typing
        case .sessions, .new: pending
        }
    }
}

/// A session just started from the new session page, with the message
/// that started it, which the session sends.
struct Started: Hashable {
    let ref: SessionRef
    let message: String
    /// Started to talk to, with no message: its room starts as it opens.
    var live = false
}

/// The app's navigation, as the mac app thinks of it: starting a session
/// is home; back leads to all sessions and then to the library of
/// projects and machines, where machines are only where things run.
struct Board: View {
    @State private var model: SessionsModel
    @State private var path = NavigationPath()
    @Environment(AppModel.self) private var app
    /// How a link asked the new session page to open: it starts listening,
    /// or a session to talk to.
    @State private var opening = Launch.Opening.typing
    /// The new session page is the one on screen.
    @State private var composing = false
    /// Ties a started session to the composer it grew out of.
    @Namespace private var hero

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
                    GitHubDestination(route: route, model: model) { server, url in
                        let pull = Route.pull(server, url)
                        opening = pull.opening(pending: opening)
                        path.append(pull)
                    }
                }
                .navigationDestination(for: Started.self) { started in
                    if let client = model.client(for: started.ref.server) {
                        SessionView(
                            client: client, id: started.ref.id,
                            initial: model.session(started.ref), first: started.message, live: started.live
                        )
                        .navigationTransition(.zoom(sourceID: NewSessionView.composerID, in: hero))
                        .onAppear { model.sessionOpened() }
                        .onDisappear { model.sessionClosed() }
                    }
                }
                .navigationDestination(for: JiraRoute.self) { route in
                    switch route {
                    case let .mine(server):
                        if let client = model.client(for: server) {
                            JiraMine(client: client)
                        }
                    case let .issue(server, key):
                        if let client = model.client(for: server) {
                            JiraIssuePage(client: client, key: key)
                        }
                    }
                }
                .navigationDestination(for: SessionRef.self) { ref in
                    if let client = model.client(for: ref.server) {
                        SessionView(client: client, id: ref.id, initial: model.session(ref))
                            .onAppear { model.sessionOpened() }
                            .onDisappear { model.sessionClosed() }
                    }
                }
        }
        // a session reaches the others through it, to hand them an answer.
        .environment(model)
        // and can open another over itself, as its own fork.
        .environment(\.openSession) { path.append($0) }
        .task { await model.poll() }
        .onChange(of: app.launch, initial: true) {
            guard let launch = app.takeLaunch() else { return }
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

    @ViewBuilder
    private func destination(_ route: Route) -> some View {
        switch route {
        case let .sessions(scope):
            SessionsView(model: model, scope: scope, new: { path.append(Route.new(scope)) })
        case let .new(scope):
            NewSessionView(
                opening: $opening,
                model: model, scope: scope, hero: hero,
                // the page stays beneath, so back returns the
                // session into the composer it came from.
                open: { path.append($0) },
                showSessions: { path.removeLast() }
            )
        case let .pull(server, url):
            NewSessionView(
                opening: $opening,
                model: model, scope: .machine(server), hero: hero,
                open: { path.append($0) },
                showSessions: { path.removeLast() },
                preset: EvClient.Repository(pullRequest: url)
            )
        }
    }
}
