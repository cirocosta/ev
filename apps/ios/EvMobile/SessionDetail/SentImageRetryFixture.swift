#if DEBUG
    @_spi(Fixtures) import EvKit
    import SwiftUI
    import UIKit

    /// A sent image's tile against a stand-in server whose first read of
    /// the blob fails (#1773): the real tile, the real client and the
    /// shared cache, so Retry is seen to ask exactly once more and the
    /// picture to come. `EV_SENT_IMAGE_FIXTURE=1` opens it in place of
    /// the app.
    struct SentImageRetryFixture: View {
        @State private var client: EvClient = {
            let config = URLSessionConfiguration.ephemeral
            config.protocolClasses = [SentImageStandIn.self]
            return EvClient(
                fixtureEndpoint: Endpoint(baseURL: URL(string: "https://sent-image.invalid")!, token: ""),
                configuration: config
            )
        }()

        private let counter = SentImageStandIn.counter

        var body: some View {
            ScrollView {
                VStack(alignment: .trailing, spacing: Space.block) {
                    Text("Look at this")
                    SentPhotos(client: client, session: "fixture", attachments: [SentImageStandIn.attachment])
                    Text("blob requests: \(counter.requests)")
                        .font(.footnote)
                        .accessibilityIdentifier("sent-image-requests")
                }
                .frame(maxWidth: .infinity, alignment: .trailing)
                .padding()
            }
        }
    }

    /// The server's blob route: a 503 the first time, the PNG after.
    final class SentImageStandIn: URLProtocol, @unchecked Sendable {
        @MainActor @Observable
        final class Counter {
            var requests = 0
        }

        @MainActor static let counter = Counter()
        static let attachment = Attachment(
            ref: String(repeating: "ab", count: 32), name: "fixture.png", mime: "image/png",
            size: UInt64(png.count), width: 120, height: 80
        )

        private static let lock = NSLock()
        private nonisolated(unsafe) static var served = 0

        static let png: Data = UIGraphicsImageRenderer(size: CGSize(width: 120, height: 80)).pngData { context in
            UIColor.systemTeal.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 120, height: 80))
        }

        override static func canInit(with request: URLRequest) -> Bool {
            request.url?.host == "sent-image.invalid"
                && request.url?.path == "/v1/sessions/fixture/blobs/\(attachment.ref)"
        }

        override static func canonicalRequest(for request: URLRequest) -> URLRequest {
            request
        }

        override func startLoading() {
            let first = Self.lock.withLock {
                Self.served += 1
                return Self.served == 1
            }
            Task { @MainActor in Self.counter.requests += 1 }
            guard let url = request.url,
                  let response = HTTPURLResponse(
                      url: url, statusCode: first ? 503 : 200, httpVersion: nil,
                      headerFields: ["Content-Type": first ? "application/json" : "image/png"]
                  )
            else {
                client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
                return
            }
            let body = first ? Data(#"{"error":{"code":"busy","message":"fixture is busy"}}"#.utf8) : Self.png
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: body)
            client?.urlProtocolDidFinishLoading(self)
        }

        override func stopLoading() {}
    }
#endif
