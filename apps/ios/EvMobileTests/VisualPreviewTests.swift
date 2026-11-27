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
        return VisualPreviewResult(identity: requestA, picture: PreviewPicture(red))
    }
    let resultB = VisualPreviewResult(identity: requestB, picture: PreviewPicture(blue))
    #expect(resultB.matching(requestB)?.picture?.image === blue)

    release.finish() // A completes after B has taken ownership of the row.
    let lateA = await slowA.value
    #expect(lateA.matching(requestA)?.picture?.image === red)
    #expect(lateA.matching(requestB) == nil)
    let shownOnB = lateA.matching(requestB)?.picture?.image ?? resultB.matching(requestB)?.picture?.image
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
    let ground = try #require(PreviewPicture.ground(of: solid)?.components)
    #expect(abs(ground[0] - 0.2) < 0.02 && abs(ground[1] - 0.4) < 0.02 && abs(ground[2] - 0.6) < 0.02)
    // a clear corner gives none: the card keeps the app's own fill.
    let clear = try #require(renderer.image { _ in }.cgImage)
    #expect(PreviewPicture.ground(of: clear) == nil)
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
        let picture = PreviewPicture(pixel)
        let renderer = HeldMermaid(gates: [gate], pictures: [picture])
        let cache = PreviewImages { _, _ in await renderer.render() }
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
        #expect(try await second.value === picture)
        #expect(try await cache.image(request, from: client) === picture)
        #expect(await renderer.calls == 1)
    }

    @MainActor
    @Test
    func theLastCancelledReaderCannotTakeTheReplacementPreview() async throws {
        let endpoint = try Endpoint(baseURL: #require(URL(string: "https://preview.example")), token: "fixture")
        let client = EvClient(endpoint: endpoint)
        let request = VisualPreviewIdentity(
            client: client,
            request: .mermaid(Data("flowchart LR; A --> B".utf8), .feed, .light)
        )
        let (firstGate, releaseFirst) = AsyncStream<Void>.makeStream()
        let (secondGate, releaseSecond) = AsyncStream<Void>.makeStream()
        let pixels = UIGraphicsImageRenderer(size: CGSize(width: 2, height: 2))
        let pictures = try [UIColor.red, .blue].map { color in
            let image = try #require(pixels.image { draw in
                color.setFill()
                draw.fill(CGRect(x: 0, y: 0, width: 2, height: 2))
            }.cgImage)
            return PreviewPicture(image)
        }
        let renderer = HeldMermaid(gates: [firstGate, secondGate], pictures: pictures)
        let cache = PreviewImages { _, _ in await renderer.render() }
        let original = Task { try await cache.image(request, from: client) }
        defer {
            original.cancel()
            releaseFirst.finish()
            releaseSecond.finish()
        }

        try await #require(waitForPreview { await renderer.calls == 1 })
        let oldWork = try await #require(cache.pendingWork(for: request))
        original.cancel()
        try await #require(waitForPreview { await cache.subscriberCount(for: request) == 0 })
        #expect(oldWork.isCancelled)

        let replacement = Task { try await cache.image(request, from: client) }
        defer { replacement.cancel() }
        try await #require(waitForPreview { await renderer.calls == 2 })

        // the first renderer ignores cancellation and answers after the second has subscribed.
        releaseFirst.finish()
        await oldWork.value
        #expect(await cache.subscriberCount(for: request) == 1)
        let laterReader = Task { try await cache.image(request, from: client) }
        defer { laterReader.cancel() }
        try await #require(waitForPreview { await cache.subscriberCount(for: request) == 2 })
        let newWork = try await #require(cache.pendingWork(for: request))
        releaseSecond.finish()
        await newWork.value
        #expect(await cache.subscriberCount(for: request) == 0)
        #expect(try await replacement.value === pictures[1])
        #expect(try await laterReader.value === pictures[1])
        #expect(try await cache.image(request, from: client) === pictures[1])
        #expect(await renderer.calls == 2)
    }

    @MainActor
    private func waitForPreview(_ condition: () async -> Bool) async throws -> Bool {
        let deadline = ContinuousClock.now + .seconds(2)
        while await !condition() {
            if ContinuousClock.now >= deadline {
                return false
            }
            try await Task.sleep(for: .milliseconds(5))
        }
        return true
    }

    private actor HeldMermaid {
        let gates: [AsyncStream<Void>]
        let pictures: [PreviewPicture]
        private(set) var calls = 0

        init(gates: [AsyncStream<Void>], pictures: [PreviewPicture]) {
            self.gates = gates
            self.pictures = pictures
        }

        func render() async -> PreviewPicture {
            let index = min(calls, pictures.count - 1)
            calls += 1
            let (gate, picture) = (gates[index], pictures[index])
            return await Task.detached {
                for await _ in gate {}
                return picture
            }.value
        }
    }
#endif
