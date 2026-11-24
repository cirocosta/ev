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
