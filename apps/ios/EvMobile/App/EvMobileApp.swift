import EvKit
import SwiftUI

@main
struct EvMobileApp: App {
    @State private var model = AppModel()

    init() {
        HangWatch.start()
    }

    var body: some Scene {
        WindowGroup {
            #if DEBUG
                if ProcessInfo.processInfo.environment["EV_PREVIEW_RETRY_FIXTURE"] != nil {
                    PreviewRetryFixture()
                } else {
                    RootView()
                        .environment(model)
                }
            #else
                RootView()
                    .environment(model)
            #endif
        }
    }
}

struct RootView: View {
    @Environment(AppModel.self) private var model
    @State private var offered = false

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
        // a pairing link, as from the camera reading a server's QR code.
        .onOpenURL { link in
            if let pairing = Pairing(link: link) {
                model.pairing = pairing
                offered = !model.clients.isEmpty
            } else if let launch = Launch(link: link) {
                // from the widget: the pages go there once they are up.
                model.launch = launch
            }
        }
        // with machines already there, the offer opens the sheet that
        // adds one; with none, the connect page is already on screen.
        .sheet(isPresented: $offered) {
            ConnectView { offered = false }
        }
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
