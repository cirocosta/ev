import AVFoundation
@testable import ev
import Testing

/// The microphone's converted sound goes into one buffer the tap keeps:
/// the same buffer for every callback of the usual size, a larger one only
/// when a callback needs more, and the larger one kept after (#1337).
@Test func theTapReusesItsOutputBuffer() throws {
    let wire = try #require(AVAudioFormat(
        commonFormat: .pcmFormatInt16,
        sampleRate: 24000,
        channels: 1,
        interleaved: true
    ))
    let scratch = RoomAudio.Scratch(format: wire)
    let first = try #require(scratch.buffer(holding: 544))
    first.frameLength = 300
    let again = try #require(scratch.buffer(holding: 544))
    #expect(again === first && again.frameLength == 0, "reused, emptied")
    #expect(try #require(scratch.buffer(holding: 100)) === first, "a smaller callback fits")
    let larger = try #require(scratch.buffer(holding: 2000))
    #expect(larger !== first && larger.frameCapacity >= 2000)
    #expect(try #require(scratch.buffer(holding: 544)) === larger, "the larger one is kept")
}
