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
}

/// A session just started from the new session page, with the message
/// that started it, which the session sends.
struct Started: Hashable {
    let ref: SessionRef
    let message: String
}

/// The app's navigation, as the mac app thinks of it: starting a session
/// is home; back leads to all sessions and then to the library of
/// projects and machines, where machines are only where things run.
struct Board: View {
    @State private var model: SessionsModel
    @State private var path = NavigationPath()
    @Environment(AppModel.self) private var app
    /// The new session page was asked for by voice: it starts listening.
    @State private var speak = false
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
                    switch route {
                    case let .sessions(scope):
                        SessionsView(
                            model: model, scope: scope,
                            open: { path.append($0) },
                            new: { path.append(Route.new(scope)) }
                        )
                    case let .new(scope):
                        NewSessionView(
                            speak: $speak,
                            model: model, scope: scope, hero: hero,
                            // the page stays beneath, so back returns the
                            // session into the composer it came from.
                            open: { path.append($0) },
                            showSessions: { path.removeLast() }
                        )
                        .onAppear { composing = true }
                        .onDisappear { composing = false }
                    case let .pull(server, url):
                        NewSessionView(
                            speak: $speak,
                            model: model, scope: .machine(server), hero: hero,
                            open: { path.append($0) },
                            showSessions: { path.removeLast() },
                            preset: EvClient.Repository(pullRequest: url)
                        )
                    }
                }
                .navigationDestination(for: GitHubRoute.self) { route in
                    GitHubDestination(route: route, model: model) { server, url in
                        path.append(Route.pull(server, url))
                    }
                }
                .navigationDestination(for: Started.self) { started in
                    if let client = model.client(for: started.ref.server) {
                        SessionView(
                            client: client, id: started.ref.id,
                            initial: model.session(started.ref), first: started.message
                        )
                        .navigationTransition(.zoom(sourceID: NewSessionView.composerID, in: hero))
                        .onAppear { model.sessionOpened() }
                        .onDisappear { model.sessionClosed() }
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
        .onChange(of: app.launch, initial: true) { _, launch in
            guard let launch else { return }
            app.launch = nil
            if case let .new(speaking) = launch {
                speak = speaking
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
}
