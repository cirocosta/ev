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
            let environment = ProcessInfo.processInfo.environment
            if environment["EV_PREVIEW_RETRY_FIXTURE"] == "mermaid-scroll",
               let address = environment["EV_URL"], let owner = URL(string: address)
            {
                MermaidScrollFixture(owner: owner)
            } else {
                retry
            }
        }

        private var retry: some View {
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

            func image() throws -> PreviewPicture {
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
                return PreviewPicture(image)
            }
        }
    }

    /// Real visible rows against a disposable owner for cold and warm scroll captures.
    private struct MermaidScrollFixture: View {
        @State private var client: EvClient
        private let stages = ["Accepted", "Queued", "Started", "Verified", "Published", "Merged"]

        init(owner: URL) {
            _client = State(initialValue: EvClient(endpoint: Endpoint(baseURL: owner, token: "")))
        }

        var body: some View {
            NavigationStack {
                ScrollView {
                    VStack(alignment: .leading, spacing: Space.block) {
                        ForEach(stages, id: \.self) { stage in
                            let source = "flowchart LR\n    A[Work] --> B[\(stage)]"
                            Text(stage).font(.headline)
                            VisualPreviewRow(
                                client: client, origin: .mermaid(Data(source.utf8)), language: "Mermaid", source: source
                            )
                        }
                    }
                    .padding(Space.block)
                }
                .background(Theme.background)
                .navigationTitle("Mermaid previews")
                .navigationBarTitleDisplayMode(.inline)
            }
        }
    }
#endif
