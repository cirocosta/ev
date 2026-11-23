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
    #expect(requestA.locator == requestB.locator)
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
