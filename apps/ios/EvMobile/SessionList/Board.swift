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
}

/// The app's navigation, as the mac app thinks of it: starting a session
/// is home; back leads to all sessions and then to the library of
/// projects and machines, where machines are only where things run.
struct Board: View {
    @State private var model: SessionsModel
    @State private var path = NavigationPath()

    init(clients: [EvClient]) {
        _model = State(initialValue: SessionsModel(clients: clients))
    }

    var body: some View {
        NavigationStack(path: $path) {
            Library(model: model)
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
                            model: model, scope: scope,
                            // the session replaces the page that started it.
                            open: { ref in
                                path.removeLast()
                                path.append(ref)
                            },
                            showSessions: { path.removeLast() }
                        )
                    }
                }
                .navigationDestination(for: SessionRef.self) { ref in
                    if let client = model.client(for: ref.server) {
                        SessionView(client: client, id: ref.id, initial: model.session(ref))
                    }
                }
        }
        .task { await model.poll() }
        .onAppear {
            guard path.isEmpty else { return }
            path.append(Route.sessions(.all))
            path.append(Route.new(.all))
            // for development: open a session of the first server at launch.
            if let id = ProcessInfo.processInfo.environment["EV_OPEN"], let first = model.machines.first {
                path.append(SessionRef(server: first.id, id: id))
            }
        }
    }
}
