import EvKit
import SwiftUI

@main
struct EvMobileApp: App {
    @State private var model: AppModel = {
        #if DEBUG
            if CredentialFixture.isOn {
                return CredentialFixture.model()
            }
        #endif
        return AppModel()
    }()

    init() {
        HangWatch.start()
    }

    var body: some Scene {
        WindowGroup {
            #if EV_DISCLOSURE_FIXTURE
                if ProcessInfo.processInfo.arguments.contains("--github-comment-disclosure-performance") {
                    GitHubGallery(part: .commentDisclosurePerformance)
                } else {
                    RootView().environment(model)
                }
            #elseif DEBUG
                if ProcessInfo.processInfo.environment["EV_PREVIEW_RETRY_FIXTURE"] != nil {
                    PreviewRetryFixture()
                } else if ProcessInfo.processInfo.environment["EV_SENT_IMAGE_FIXTURE"] != nil {
                    SentImageRetryFixture()
                } else if ProcessInfo.processInfo.environment["EV_QUESTION_FIXTURE"] != nil {
                    QuestionFixture()
                } else if ComponentGallery.isOn {
                    ComponentGallery()
                        .preferredColorScheme(ComponentGallery.captureScheme)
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
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var phase
    @State private var offered = false

    var body: some View {
        Group {
            if !model.clients.isEmpty {
                // one board for as long as there are machines: pairing or
                // removing one is reconciled inside it, so the page on
                // screen, its draft and its place stay (#1541).
                Board(clients: model.clients)
                    .transition(.opacity)
                    .safeAreaInset(edge: .top) {
                        if !model.unreadable.isEmpty {
                            UnreadableCredentials()
                        }
                    }
            } else if model.restoring {
                // while the saved machines are read, the paper alone: the
                // page to pair a first machine is not for someone who has
                // some. a view all the same, for the links and the
                // background below to hold on to.
                Color.clear
            } else if !model.unreadable.isEmpty {
                // saved machines whose credential could not be read are
                // still paired: not the page to pair a first one.
                UnreadableCredentials(page: true)
            } else {
                ConnectView()
                    .transition(.opacity)
            }
        }
        .animation(Motion.arrive(reduceMotion), value: model.clients.isEmpty)
        .onChange(of: phase) { _, phase in
            // a keychain locked at launch may be readable once the
            // person is back in the app.
            if phase == .active {
                Task { await model.retryCredentials() }
            }
        }
        .onChange(of: model.restoring) { _, restoring in
            // a pairing link that came while the saved machines were
            // read: they are here now, so it opens the sheet that adds one.
            if !restoring, model.pairing != nil, !model.clients.isEmpty {
                offered = true
            }
        }
        // a pairing link, as from the camera reading a server's QR code.
        .onOpenURL { link in
            if let pairing = Pairing(link: link) {
                model.pairing = pairing
                offered = !model.clients.isEmpty
            } else if let launch = Launch(link: link) {
                // from the widget: the pages go there once they are up.
                model.arrive(launch)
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
