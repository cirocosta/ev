import EvKit
import SwiftUI

@main
struct EvMobileApp: App {
    @State private var model = AppModel()

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(model)
        }
    }
}

struct RootView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        Group {
            if !model.clients.isEmpty {
                Board(clients: model.clients)
                    .id(model.endpoints)
                    .transition(.opacity)
            } else {
                ConnectView()
                    .transition(.opacity)
            }
        }
        .animation(.smooth, value: model.clients.isEmpty)
        .background {
            // the app's paper under everything, edge to edge and under the
            // keyboard: wherever a page does not reach, this shows, never
            // the window's bare black.
            Theme.background.ignoresSafeArea()
            FirstUse()
            // only in measurement runs.
            if FrameMeter.enabled {
                FrameMeterReadout()
            }
        }
    }
}
