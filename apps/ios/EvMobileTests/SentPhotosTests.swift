@testable import ev
import EvKit
import Testing
import UIKit

private let ref = String(repeating: "ab", count: 32)

private func client(_ host: String) throws -> EvClient {
    try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "https://\(host).example")), token: host))
}

private func png(width: Int, height: Int) throws -> Data {
    let format = UIGraphicsImageRendererFormat()
    format.scale = 1
    let image = UIGraphicsImageRenderer(size: CGSize(width: width, height: height), format: format).image { context in
        UIColor.red.setFill()
        context.cgContext.fill(CGRect(x: 0, y: 0, width: width, height: height))
    }
    return try #require(image.pngData())
}

/// Counts reads and holds each one until it is let go.
private actor Reads {
    var count = 0
    var waiting: [CheckedContinuation<Void, Never>] = []

    func read() async {
        count += 1
        await withCheckedContinuation { waiting.append($0) }
    }

    func releaseAll() {
        waiting.forEach { $0.resume() }
        waiting.removeAll()
    }

    func until(_ n: Int) async {
        while count < n {
            await Task.yield()
        }
    }
}

@Test
func aTileKeepsTheSavedShapeWithinBounds() {
    #expect(SentPhotos.tile(Attachment(ref: ref, width: 4000, height: 3000), among: 1) == CGSize(
        width: 200,
        height: 150
    ))
    #expect(SentPhotos.tile(Attachment(ref: ref, width: 1000, height: 2000), among: 2) == CGSize(
        width: 55,
        height: 110
    ))
    // a sliver is still a tile, and unknown dimensions reserve a square.
    #expect(SentPhotos.tile(Attachment(ref: ref, width: 9000, height: 100), among: 1) == CGSize(
        width: 200,
        height: 100
    ))
    #expect(SentPhotos.tile(Attachment(ref: ref), among: 3) == CGSize(width: 110, height: 110))
}

@Test
func repeatedReadsOfOneImageShareARequestAndTheCache() async throws {
    let reads = Reads()
    let bytes = try png(width: 900, height: 300)
    let images = SentImages { _, _, _ in
        await reads.read()
        return bytes
    }
    let owner = try client("a")
    let tile = SentImages.Identity(client: owner, session: "s", ref: ref, rendition: .tile)
    let first = Task { await images.image(tile, size: UInt64(bytes.count), from: owner) }
    let second = Task { await images.image(tile, size: UInt64(bytes.count), from: owner) }
    await reads.until(1)
    while await images.flightCount != 1 {
        await Task.yield()
    }
    await reads.releaseAll()
    let a = await first.value
    let b = await second.value
    #expect(await reads.count == 1)
    #expect(a.picture === b.picture)
    // decoded to the rendition's size, not the original's.
    #expect(a.picture?.image.width == SentImages.Rendition.tile.rawValue)
    // and a third read comes from the cache.
    let c = await images.image(tile, size: UInt64(bytes.count), from: owner)
    #expect(c.picture === a.picture)
    #expect(await reads.count == 1)
}

@Test
func aResultBelongsOnlyToItsPairing() throws {
    let a = try client("a")
    let b = try client("b")
    let onA = SentImages.Identity(client: a, session: "s", ref: ref, rendition: .tile)
    let onB = SentImages.Identity(client: b, session: "s", ref: ref, rendition: .tile)
    #expect(onA != onB)
    let late = SentImages.Result(identity: onA, picture: nil, failure: .unreached)
    #expect(late.matching(onB) == nil)
    #expect(late.matching(onA) != nil)
}

@Test
func aMissingImageIsNotAskedAsAgainAndALostOneIs() async throws {
    let owner = try client("a")
    let identity = SentImages.Identity(client: owner, session: "s", ref: ref, rendition: .tile)
    let missing = SentImages { _, _, _ in throw EvError(status: 404, code: "not_found", message: "") }
    #expect(await missing.image(identity, size: 10, from: owner).failure == .missing)
    let garbage = SentImages { _, _, _ in Data("not an image".utf8) }
    #expect(await garbage.image(identity, size: 10, from: owner).failure == .missing)
    let lost = SentImages { _, _, _ in throw URLError(.timedOut) }
    #expect(await lost.image(identity, size: 10, from: owner).failure == .unreached)
    let busy = SentImages { _, _, _ in throw EvError(status: 429, code: "busy", message: "") }
    #expect(await busy.image(identity, size: 10, from: owner).failure == .unreached, "a 429 counted as gone")
}

/// A read that failed is asked again on a retry, once, and brings the image.
@Test
func aRetryAfterALostReadAsksOnceMore() async throws {
    let owner = try client("a")
    let identity = SentImages.Identity(client: owner, session: "s", ref: ref, rendition: .tile)
    let image = try png(width: 20, height: 10)
    let calls = Counter()
    let images = SentImages { _, _, _ in
        if await calls.next() == 1 {
            throw URLError(.timedOut)
        }
        return image
    }
    #expect(await images.image(identity, size: UInt64(image.count), from: owner).failure == .unreached)
    #expect(await images.image(identity, size: UInt64(image.count), from: owner).picture != nil)
    #expect(await calls.count == 2)
}

private actor Counter {
    private(set) var count = 0
    func next() -> Int {
        count += 1
        return count
    }
}

@Test
func readsInFlightStayWithinTheByteBudget() async throws {
    let reads = Reads()
    let bytes = try png(width: 8, height: 8)
    let images = SentImages(byteBudget: 100) { _, _, _ in
        await reads.read()
        return bytes
    }
    let owner = try client("a")
    let refs = ["aa", "bb", "cc"]
    let tasks = refs.map { ref in
        Task {
            await images.image(
                SentImages.Identity(client: owner, session: "s", ref: ref, rendition: .tile), size: 60, from: owner
            )
        }
    }
    await reads.until(1)
    for _ in 0 ..< 50 {
        await Task.yield()
    }
    // 60 bytes in flight: a second 60 would pass the budget of 100.
    #expect(await reads.count == 1)
    #expect(await images.bytesInFlight == 60)
    for n in 2 ... 3 {
        await reads.releaseAll()
        await reads.until(n)
    }
    await reads.releaseAll()
    for task in tasks {
        #expect(await task.value.picture != nil)
    }
    #expect(await images.bytesInFlight == 0)
}

@Test
func aReadNobodyWaitsForIsCancelled() async throws {
    let reads = Reads()
    let images = SentImages { _, _, _ in
        await reads.read()
        try Task.checkCancellation()
        return Data()
    }
    let owner = try client("a")
    let identity = SentImages.Identity(client: owner, session: "s", ref: ref, rendition: .tile)
    let reader = Task { await images.image(identity, size: 10, from: owner) }
    await reads.until(1)
    reader.cancel()
    while await images.flightCount != 0 {
        await Task.yield()
    }
    await reads.releaseAll()
    #expect(await reader.value.picture == nil)
    #expect(await images.bytesInFlight == 0)
}
