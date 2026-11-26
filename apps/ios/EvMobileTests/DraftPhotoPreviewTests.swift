@testable import ev
import EvKit
import Testing
import UIKit

@MainActor
@Test func twoDraftPhotoPreviewsSurviveReopening() async throws {
    let directory = FileManager.default.temporaryDirectory.appending(path: EvID.make())
    defer { try? FileManager.default.removeItem(at: directory) }
    let first = try GitHub.DraftPhoto(url: #require(URL(string: "https://example.com/first.png")))
    let second = try GitHub.DraftPhoto(url: #require(URL(string: "https://example.com/second.png")))
    let server = try #require(URL(string: "http://localhost:7448"))
    let target = GitHub.DraftTarget(
        server: server, repository: .init(owner: "fixture", name: "app"), purpose: "comment", kind: .issue, number: 7
    )
    var draft = GitHub.Draft(target: target, body: "Keep this text.")
    draft.attachPhoto(first)
    draft.attachPhoto(second)

    let initial = DraftPhotoPreviewStore(directory: directory)
    await initial.save(swatch(.blue), for: first.id)
    await initial.save(swatch(.orange), for: second.id)
    let reopened = DraftPhotoPreviewStore(directory: directory)
    var restored = try JSONDecoder().decode(GitHub.Draft.self, from: JSONEncoder().encode(draft))
    let photos = restored.photoContent.photos
    #expect(photos == [first, second])
    let firstPreview = try #require(await reopened.load(first.id)?.pngData())
    let secondPreview = try #require(await reopened.load(second.id)?.pngData())
    #expect(firstPreview != secondPreview)

    restored.removePhoto(id: second.id)
    #expect(restored.photoContent.photos == [first])
    #expect(restored.body == "Keep this text.\n\n![Photo](<https://example.com/first.png>)")
}

@MainActor
@Test func draftPreviewStorageIsBounded() async throws {
    let directory = FileManager.default.temporaryDirectory.appending(path: EvID.make())
    defer { try? FileManager.default.removeItem(at: directory) }
    let store = DraftPhotoPreviewStore(directory: directory, fileLimit: 1)
    let first = EvID.make()
    let second = EvID.make()
    let image = swatch(.blue)
    await store.save(image, for: first)
    await store.save(image, for: second)
    await store.save(image, for: "../outside")
    #expect(await store.load(first) == nil)
    #expect(await store.load(second) != nil)
    #expect(await store.load("../outside") == nil)
    #expect(try FileManager.default.contentsOfDirectory(atPath: directory.path) == ["\(second).jpg"])
    let file = directory.appending(path: "\(second).jpg")
    try Data(repeating: 0, count: 17 << 10).write(to: file)
    #expect(await store.load(second) == nil)
}

@MainActor
private func swatch(_ color: UIColor) -> UIImage {
    UIGraphicsImageRenderer(size: CGSize(width: 16, height: 16)).image { context in
        color.setFill()
        context.fill(CGRect(x: 0, y: 0, width: 16, height: 16))
    }
}
