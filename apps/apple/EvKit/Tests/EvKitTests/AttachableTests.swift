@testable import EvKit
import Foundation
import Testing

private func be16(_ n: Int) -> [UInt8] {
    [UInt8(n >> 8 & 0xFF), UInt8(n & 0xFF)]
}

private func be32(_ n: Int) -> [UInt8] {
    be16(n >> 16) + be16(n & 0xFFFF)
}

/// The start of a PNG that says it is `width` by `height`, padded to
/// `bytes`: only its header is read.
private func png(_ width: Int, _ height: Int, bytes: Int = 64) -> Data {
    let header: [UInt8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] + be32(13) + Array("IHDR".utf8)
        + be32(width) + be32(height)
    return Data(header) + Data(count: max(0, bytes - header.count))
}

private func gif(_ width: Int, _ height: Int, bytes: Int = 64) -> Data {
    let header = Array("GIF89a".utf8) + [
        UInt8(width & 0xFF),
        UInt8(width >> 8),
        UInt8(height & 0xFF),
        UInt8(height >> 8),
    ]
    return Data(header) + Data(count: max(0, bytes - header.count))
}

/// A JPEG whose frame header comes after an application segment, as a
/// camera's does after its EXIF.
private func jpeg(_ width: Int, _ height: Int, bytes: Int = 64) -> Data {
    let app: [UInt8] = [0xFF, 0xE1] + be16(10) + [UInt8](repeating: 0, count: 8)
    let frame: [UInt8] = [0xFF, 0xC2] + be16(11) + [8] + be16(height) + be16(width) + [1, 1, 0x11, 0]
    let header = [0xFF, 0xD8] + app + frame
    return Data(header) + Data(count: max(0, bytes - header.count))
}

/// The size of an image is read from its header, as the server reads it.
@Test func anImagesSizeIsReadFromItsHeader() {
    #expect(Attachable.format(of: png(1, 1)) == .png)
    #expect(Attachable.format(of: jpeg(1, 1)) == .jpeg)
    #expect(Attachable.format(of: gif(1, 1)) == .gif)
    #expect(Attachable.format(of: Data("ftypheic".utf8)) == nil)
    #expect(Attachable.size(of: png(640, 480)).map { [$0.width, $0.height] } == [640, 480])
    #expect(Attachable.size(of: jpeg(4032, 3024)).map { [$0.width, $0.height] } == [4032, 3024])
    #expect(Attachable.size(of: gif(300, 9000)).map { [$0.width, $0.height] } == [300, 9000])
    // cut short, or not an image: no size, and no crash. a slice reads
    // from its own start.
    #expect(Attachable.size(of: png(640, 480).prefix(20)) == nil)
    #expect(Attachable.size(of: jpeg(640, 480).prefix(9)) == nil)
    #expect(Attachable.size(of: Data([0xFF, 0xD8, 0xFF])) == nil)
    #expect(Attachable.size(of: Data()) == nil)
    let slice = (Data([0, 0, 0]) + png(640, 480)).dropFirst(3)
    #expect(Attachable.size(of: slice).map { [$0.width, $0.height] } == [640, 480])
}

/// At the server's limits an original goes as it is; just over either
/// one it is not uploaded as it is: a still image is made smaller, and a
/// GIF, whose animation that would lose, is refused here (#1415).
@Test func anImageTheServerWouldRefuseIsNotUploadedAsItIs() {
    let (most, side) = (Attachable.bytes, Attachable.side)
    #expect(most == 16 << 20 && side == 8192)
    #expect(Attachable.plan(for: png(side, side, bytes: most)) == .original(mime: "image/png"))
    #expect(Attachable.plan(for: jpeg(side, 1, bytes: most)) == .original(mime: "image/jpeg"))
    #expect(Attachable.plan(for: gif(side, side, bytes: most)) == .original(mime: "image/gif"))

    #expect(Attachable.plan(for: png(100, 100, bytes: most + 1)) == .shrink)
    #expect(Attachable.plan(for: png(side + 1, 100)) == .shrink)
    #expect(Attachable.plan(for: jpeg(100, side + 1)) == .shrink)
    #expect(Attachable.plan(for: jpeg(100, 100, bytes: most + 1)) == .shrink)
    // a format the server does not take is converted, as before.
    #expect(Attachable.plan(for: Data("....ftypheic".utf8)) == .shrink)

    for big in [gif(side + 1, 10), gif(10, side + 1), gif(10, 10, bytes: most + 1)] {
        guard case let .refuse(reason) = Attachable.plan(for: big) else {
            Issue.record("an oversized GIF was not refused")
            continue
        }
        #expect(reason.contains("16 MB") && reason.contains("8192"))
    }
    // an empty image is the server's to refuse with its own words.
    #expect(Attachable.plan(for: png(0, 10)) == .original(mime: "image/png"))
}

/// What was converted is checked again before it is sent.
@Test func aConvertedImageIsCheckedAgain() {
    #expect(Attachable.fits(jpeg(4096, 3072, bytes: 1 << 20)))
    #expect(!Attachable.fits(jpeg(4096, 3072, bytes: Attachable.bytes + 1)))
    #expect(!Attachable.fits(jpeg(9000, 3072)))
}
