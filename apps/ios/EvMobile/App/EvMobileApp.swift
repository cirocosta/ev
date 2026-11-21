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
            if let client = model.client {
                SessionsView(client: client)
                    .id(client.endpoint)
                    .transition(.opacity)
            } else {
                ConnectView()
                    .transition(.opacity)
            }
        }
        .animation(.smooth, value: model.endpoint)
    }
}
