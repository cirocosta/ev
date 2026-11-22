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
            FirstUse()
            // only in measurement runs.
            if FrameMeter.enabled {
                FrameMeterReadout()
            }
        }
    }
}

/// Builds an answer once as the app starts, where no one can see it: the
/// views that render Markdown, the streamed text's renderer, and the
/// shimmer. The first time SwiftUI builds a kind of view it sets that kind
/// up, which takes a few frames. Paid here, at launch, those frames are
/// not dropped when the first answer of the day begins to stream.
private struct FirstUse: View {
    @State private var done = false
    private let sample = "# Title\n\nSome **bold** and `code` text.\n\n- one\n- two\n\n> quote\n\n```sh\necho\n```"

    var body: some View {
        if !done {
            VStack {
                MarkdownText(source: sample, streaming: true)
                MarkdownText(source: sample)
                Text("Working").shimmering()
            }
            .frame(width: 240)
            // drawn, so the setup happens, but too faint to see, and
            // clipped to a point.
            .opacity(0.02)
            .frame(width: 1, height: 1)
            .clipped()
            .allowsHitTesting(false)
            .accessibilityHidden(true)
            .task {
                try? await Task.sleep(for: .seconds(1.5))
                done = true
            }
        }
    }
}
