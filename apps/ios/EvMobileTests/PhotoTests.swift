@testable import ev
import EvKit
import Foundation
import Testing
import UIKit

private func png(_ width: Int, _ height: Int) -> Data {
    let format = UIGraphicsImageRendererFormat()
    format.scale = 1
    let renderer = UIGraphicsImageRenderer(size: CGSize(width: width, height: height), format: format)
    return renderer.pngData { context in
        UIColor.systemTeal.setFill()
        context.fill(CGRect(x: 0, y: 0, width: width, height: height))
    }
}

/// An image the server takes goes byte for byte, with its type; a still
/// image too wide for it is made smaller, as a JPEG the server takes; a
/// GIF too large is refused before any preview is made of it (#1415).
@Test
func aPhotoTheServerWouldRefuseIsNotUploadedAsItIs() async throws {
    let small = png(64, 48)
    let kept = try await Composer.prepare(small)
    #expect(kept.bytes == small && kept.mime == "image/png")
    #expect(kept.preview != nil)

    let wide = png(Attachable.side + 1, 8)
    #expect(!Attachable.fits(wide))
    let shrunk = try await Composer.prepare(wide)
    #expect(shrunk.mime == "image/jpeg" && Attachable.fits(shrunk.bytes))
    #expect(try #require(Attachable.size(of: shrunk.bytes)).width <= 4096)

    // a GIF's header that says it is too wide: nothing is decoded.
    let gif = Data(Array("GIF89a".utf8) + [0x01, 0x21, 0x10, 0x00]) + Data(count: 64)
    await #expect(throws: Composer.Unsendable.self) {
        try await Composer.prepare(gif)
    }
    await #expect(throws: Composer.Unsendable.self) {
        try await Composer.prepare(Data("not an image".utf8))
    }
}

/// Edit on a refused message waits for uploads in flight, picked or
/// pasted: one that landed after a take-back of eight would make nine.
/// Once it failed, nothing holds a place and the eight come back whole.
@Test func aRefusedMessageWaitsForUploadsInFlight() {
    #expect(!Composer.canTakeBack(draft: "", attached: 0, pending: 1), "held upload")
    #expect(Composer.room(attached: 8, pending: 1) == 0)
    #expect(Composer.canTakeBack(draft: "", attached: 0, pending: 0), "the upload failed")
    #expect(!Composer.canTakeBack(draft: "x", attached: 0, pending: 0))
    #expect(!Composer.canTakeBack(draft: "", attached: 1, pending: 0))
}

@MainActor @Test func goalPayloadTracksPendingAndReadyPhotos() async throws {
    let start = SessionStart()
    let photos = DraftPhotos()
    let goal = Draft(text: "ship it", revision: 1, mode: .goal)
    let ordinary = Draft(text: "ship it", revision: 2, mode: nil)
    let image = png(32, 24)
    let (stream, loader) = AsyncStream<Data>.makeStream()

    let empty = start.payload(resuming: nil, draft: goal, photos: photos)
    #expect(empty.canSend && !empty.goalPhotoConflict && empty.photos.isEmpty)
    photos.add([{ for await data in stream {
        return data
    }; return nil }]) { Issue.record("\($0)") }
    #expect(photos.preparing == 1 && photos.items.isEmpty)
    let pending = start.payload(resuming: nil, draft: goal, photos: photos)
    #expect(pending.draft == goal && pending.photos.isEmpty)
    #expect(pending.goalPhotoConflict && !pending.canSend)

    loader.yield(image)
    loader.finish()
    let clock = ContinuousClock()
    let deadline = clock.now.advanced(by: .seconds(3))
    while photos.preparing > 0, clock.now < deadline {
        try await Task.sleep(for: .milliseconds(10))
    }
    let photo = try #require(photos.items.first)
    #expect(photos.preparing == 0 && photos.items.count == 1)
    let ready = start.payload(resuming: nil, draft: goal, photos: photos)
    #expect(ready.draft == goal && ready.photos == [photo])
    #expect(ready.goalPhotoConflict && !ready.canSend)
    #expect(pending.photos.isEmpty && pending.goalPhotoConflict, "earlier payload is a snapshot")
    #expect(photos.items == [photo] && start.resumeChoice?.id == nil)

    let message = start.payload(resuming: nil, draft: ordinary, photos: photos)
    #expect(message.draft == ordinary && message.photos == [photo])
    #expect(message.canSend && !message.goalPhotoConflict)
}

@MainActor @Test func savedStartChoiceDoesNotUseAnUnrelatedGoalDraft() throws {
    let start = SessionStart()
    let photos = DraftPhotos()
    let goal = Draft(text: "new goal", revision: 2, mode: .goal)
    let savedDraft = Draft(text: "saved message", revision: 1, mode: nil)
    let savedPhoto = StartPhoto(photo: Composer.Photo(bytes: Data([1]), mime: "image/png"))
    var saved = try Attempt(
        machine: #require(URL(string: "http://127.0.0.1:9")),
        id: "saved",
        place: .ownFolder,
        project: nil
    )
    saved.prompt = savedDraft
    saved.photos = [savedPhoto]
    let (stream, loader) = AsyncStream<Data>.makeStream()
    photos.add([{ for await data in stream {
        return data
    }; return nil }]) { _ in }
    defer { loader.finish() }
    #expect(photos.preparing == 1)

    start.resumeChoice = (saved.id, false)
    let chosen = start.payload(resuming: saved, draft: goal, photos: photos)
    #expect(chosen.draft == savedDraft && chosen.photos == [savedPhoto])
    #expect(!chosen.asksChoice && chosen.canSend && !chosen.goalPhotoConflict && chosen.replacing == nil)
    #expect(photos.preparing == 1 && photos.items.isEmpty)

    start.resumeChoice = (saved.id, true)
    let replacement = start.payload(resuming: saved, draft: goal, photos: photos)
    #expect(replacement.draft == goal && replacement.replacing == saved.id)
    #expect(replacement.goalPhotoConflict && !replacement.canSend)

    start.resumeChoice = ("another-start", true)
    let stale = start.payload(resuming: saved, draft: goal, photos: photos)
    #expect(stale.draft == goal && stale.photos.isEmpty)
    #expect(stale.asksChoice && !stale.canSend && stale.replacing == nil)
    #expect(chosen.draft == savedDraft && chosen.photos == [savedPhoto], "choice remains a snapshot")
}
