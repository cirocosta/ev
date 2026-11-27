@testable import ev
import EvKit
import Testing
import UIKit

@MainActor
@Test(arguments: [VisualPreviewLocator.Size.feed, .detail])
func lateVisualResultBelongsOnlyToItsServer(size: VisualPreviewLocator.Size) async throws {
    let a = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "https://a.example")), token: "a"))
    let b = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "https://b.example")), token: "b"))
    let locator = VisualPreviewLocator(session: "same", sequence: 42, offset: 0, size: size, theme: .light)
    let requestA = VisualPreviewIdentity(client: a, locator: locator)
    let requestB = VisualPreviewIdentity(client: b, locator: locator)
    #expect(requestA.request == requestB.request)
    #expect(requestA != requestB) // an unchanged wire locator still restarts the task

    let renderer = UIGraphicsImageRenderer(size: CGSize(width: 2, height: 2))
    func pixel(_ color: UIColor) throws -> CGImage {
        try #require(renderer.image { context in
            color.setFill()
            context.cgContext.fill(CGRect(x: 0, y: 0, width: 2, height: 2))
        }.cgImage)
    }
    let red = try pixel(.red)
    let blue = try pixel(.blue)
    let (gate, release) = AsyncStream<Void>.makeStream()
    let slowA = Task { @MainActor in
        for await _ in gate {}
        return VisualPreviewResult(identity: requestA, image: red)
    }
    let resultB = VisualPreviewResult(identity: requestB, image: blue)
    #expect(resultB.matching(requestB)?.image === blue)

    release.finish() // A completes after B has taken ownership of the row.
    let lateA = await slowA.value
    #expect(lateA.matching(requestA)?.image === red)
    #expect(lateA.matching(requestB) == nil)
    let shownOnB = lateA.matching(requestB)?.image ?? resultB.matching(requestB)?.image
    #expect(shownOnB === blue)
}

/// What the server refuses stays source; what was lost on the way, or
/// found the renderer full, may be asked again.
@Test
func onlyAPreviewThatMayStillComeOffersRetry() {
    typealias Again = VisualPreviewResult.Again
    #expect(Again.after(URLError(.timedOut)) == .unreached)
    #expect(Again.after(URLError(.notConnectedToInternet)) == .unreached)
    #expect(Again.after(EvError(status: 502, code: "", message: "")) == .unreached)
    #expect(Again.after(EvError(status: 503, code: "visual_preview_busy", message: "")) == .busy)
    #expect(Again.after(EvError(status: 404, code: "not_found", message: "")) == nil)
    #expect(Again.after(EvError(status: 422, code: "invalid_visual", message: "")) == nil)
    #expect(Again.after(EvError(status: 503, code: "visual_preview_dormant", message: "")) == nil)
}

/// A picture's card takes the color the picture is drawn on.
@MainActor @Test
func aPreviewCardTakesThePicturesGround() throws {
    let renderer = UIGraphicsImageRenderer(size: CGSize(width: 4, height: 4))
    let solid = try #require(renderer.image { context in
        UIColor(red: 0.2, green: 0.4, blue: 0.6, alpha: 1).setFill()
        context.cgContext.fill(CGRect(x: 0, y: 0, width: 4, height: 4))
    }.cgImage)
    let ground = try #require(VisualPreviewResult.ground(of: solid)?.components)
    #expect(abs(ground[0] - 0.2) < 0.02 && abs(ground[1] - 0.4) < 0.02 && abs(ground[2] - 0.6) < 0.02)
    // a clear corner gives none: the card keeps the app's own fill.
    let clear = try #require(renderer.image { _ in }.cgImage)
    #expect(VisualPreviewResult.ground(of: clear) == nil)
}

@Test
func mermaidPreviewIdentityUsesTheOwnerAndExactSourceBytes() throws {
    let endpoint = try Endpoint(baseURL: #require(URL(string: "https://preview.example")), token: "fixture")
    let first = EvClient(endpoint: endpoint)
    let second = EvClient(endpoint: endpoint)
    let original = Data("flowchart LR; A[é]".utf8)
    let decomposed = Data("flowchart LR; A[e\u{0301}]".utf8)
    let identity = VisualPreviewIdentity(client: first, request: .mermaid(original, .feed, .light))

    #expect(identity == VisualPreviewIdentity(client: first, request: .mermaid(original, .feed, .light)))
    #expect(identity != VisualPreviewIdentity(client: second, request: .mermaid(original, .feed, .light)))
    #expect(identity != VisualPreviewIdentity(client: first, request: .mermaid(decomposed, .feed, .light)))
    #expect(identity != VisualPreviewIdentity(client: first, request: .mermaid(original, .feed, .dark)))
    #expect(identity != VisualPreviewIdentity(client: first, request: .mermaid(original, .detail, .light)))
}

#if DEBUG
    @MainActor
    @Test
    func identicalVisibleMermaidPreviewsShareOneRequest() async throws {
        let endpoint = try Endpoint(baseURL: #require(URL(string: "https://preview.example")), token: "fixture")
        let client = EvClient(endpoint: endpoint)
        let request = VisualPreviewIdentity(
            client: client,
            request: .mermaid(Data("flowchart LR; A --> B".utf8), .feed, .light)
        )
        let (gate, release) = AsyncStream<Void>.makeStream()
        let pixel = try #require(UIGraphicsImageRenderer(size: CGSize(width: 1, height: 1)).image { draw in
            UIColor.red.setFill()
            draw.fill(CGRect(x: 0, y: 0, width: 1, height: 1))
        }.cgImage)
        let renderer = HeldMermaid(gate: gate, pixel: pixel)
        let cache = PreviewImages { _, _ in try await renderer.render() }
        let first = Task { try await cache.image(request, from: client) }
        let second = Task { try await cache.image(request, from: client) }
        defer {
            first.cancel()
            second.cancel()
            release.finish()
        }

        let deadline = ContinuousClock.now + .seconds(2)
        while await cache.subscriberCount(for: request) != 2, ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        try await #require(cache.subscriberCount(for: request) == 2)
        var cancelled: Bool?
        let observation = Task { @MainActor in
            switch await first.result {
            case .success: cancelled = false
            case let .failure(error): cancelled = error is CancellationError
            }
        }
        defer { observation.cancel() }
        first.cancel()
        let cancellationDeadline = ContinuousClock.now + .seconds(2)
        while cancelled == nil, ContinuousClock.now < cancellationDeadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(cancelled == true, "the reader must leave before the renderer answers")

        release.finish()
        #expect(try await second.value === pixel)
        #expect(try await cache.image(request, from: client) === pixel)
        #expect(await renderer.calls == 1)
    }

    private actor HeldMermaid {
        let gate: AsyncStream<Void>
        let pixel: CGImage
        private(set) var calls = 0

        init(gate: AsyncStream<Void>, pixel: CGImage) {
            self.gate = gate
            self.pixel = pixel
        }

        func render() async throws -> CGImage {
            calls += 1
            for await _ in gate {}
            try Task.checkCancellation()
            return pixel
        }
    }
#endif
