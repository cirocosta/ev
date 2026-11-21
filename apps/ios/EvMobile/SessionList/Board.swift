import EvKit
import SwiftUI

/// Where a navigation goes: a machine's sessions (nil for all of them).
enum Route: Hashable {
    case sessions(URL?)
}

/// The app's navigation: Machines at the root, a list of sessions one
/// level down, and a session below that. It opens on all sessions, so a
/// single machine never notices the level above.
struct Board: View {
    @State private var model: SessionsModel
    @State private var path = NavigationPath()

    init(clients: [EvClient]) {
        _model = State(initialValue: SessionsModel(clients: clients))
    }

    var body: some View {
        NavigationStack(path: $path) {
            MachinesList(model: model)
                .navigationDestination(for: Route.self) { route in
                    switch route {
                    case let .sessions(scope):
                        SessionsView(model: model, scope: scope) { path.append($0) }
                    }
                }
                .navigationDestination(for: SessionRef.self) { ref in
                    if let client = model.client(for: ref.server) {
                        SessionView(client: client, id: ref.id, initial: model.sessions.first { $0.id == ref.id })
                    }
                }
        }
        .task { await model.poll() }
        .onAppear {
            guard path.isEmpty else { return }
            path.append(Route.sessions(nil))
            // for development: open a session of the first server at launch.
            if let id = ProcessInfo.processInfo.environment["EV_OPEN"], let first = model.machines.first {
                path.append(SessionRef(server: first.id, id: id))
            }
        }
    }
}
