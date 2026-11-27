#if DEBUG
    import EvKit
    import ImageIO
    import SwiftUI

    /// Exercises the real row without a server or a model turn.
    struct PreviewRetryFixture: View {
        @State private var stub = Stub()
        @State private var client = EvClient(
            endpoint: Endpoint(baseURL: URL(string: "https://preview.example")!, token: "")
        )

        var body: some View {
            ScrollView {
                VStack(alignment: .leading) {
                    Text("Preview fixture anchor")
                    VisualPreviewRow(
                        client: client, origin: .journal(session: "fixture", sequence: 1, offset: 0),
                        language: "svg", source: "<svg/>", load: { [stub] _, _ in
                            try await stub.image()
                        }
                    )
                }
                .padding()
            }
        }

        private actor Stub {
            private var failing = true
            /// `offline` fails the first request as a lost connection
            /// does; anything else, as a full renderer queue.
            private let offline = ProcessInfo.processInfo.environment["EV_PREVIEW_RETRY_FIXTURE"] == "offline"

            func image() throws -> CGImage {
                if failing {
                    failing = false
                    if offline {
                        throw URLError(.notConnectedToInternet)
                    }
                    throw EvError(status: 503, code: "visual_preview_busy", message: "fixture queue is full")
                }
                let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgaPgPAAIDAYAkYfWXAAAAAElFTkSuQmCC"
                guard let data = Data(base64Encoded: png),
                      let source = CGImageSourceCreateWithData(data as CFData, nil),
                      let image = CGImageSourceCreateImageAtIndex(source, 0, nil)
                else { throw CocoaError(.fileReadCorruptFile) }
                return image
            }
        }
    }
#endif
