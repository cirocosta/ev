#if DEBUG || EV_DISCLOSURE_FIXTURE
    import Foundation
    import OSLog
    import UIKit

    final class DisclosurePreviewRecorder: URLProtocol, @unchecked Sendable {
        override static func canInit(with request: URLRequest) -> Bool {
            request.url?.host == "disclosure.invalid" && request.url?.path == "/v1/mermaid-preview"
        }

        override static func canonicalRequest(for request: URLRequest) -> URLRequest {
            request
        }

        override func startLoading() {
            Logger(subsystem: "dev.cirocosta.ev.mobile", category: "DisclosureFixture")
                .notice("Mermaid preview request")
            let renderer = UIGraphicsImageRenderer(size: CGSize(width: 120, height: 45))
            let png = renderer.pngData { context in
                UIColor.systemBlue.setFill()
                context.fill(CGRect(x: 0, y: 0, width: 120, height: 45))
                UIColor.white.setFill()
                context.fill(CGRect(x: 18, y: 16, width: 84, height: 13))
            }
            guard let url = request.url,
                  let response = HTTPURLResponse(
                      url: url,
                      statusCode: 200,
                      httpVersion: nil,
                      headerFields: ["Content-Type": "image/png"]
                  )
            else {
                client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
                return
            }
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: png)
            client?.urlProtocolDidFinishLoading(self)
        }

        override func stopLoading() {}
    }
#endif
