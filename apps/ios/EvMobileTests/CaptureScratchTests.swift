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

/// Made at the tap's nominal size, the first callback of that size gets the
/// buffer made with the tap, not a new one; a larger callback still grows it.
@Test func aPrewarmedTapServesItsFirstCallback() throws {
    let wire = try #require(AVAudioFormat(
        commonFormat: .pcmFormatInt16,
        sampleRate: 24000,
        channels: 1,
        interleaved: true
    ))
    let mic = try #require(AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 1))
    let nominal = RoomAudio.Scratch.frames(for: 1024, from: mic, to: wire)
    #expect(nominal == 544)
    let scratch = RoomAudio.Scratch(format: wire, frames: nominal)
    let first = try #require(scratch.buffer(holding: nominal))
    #expect(try #require(scratch.buffer(holding: nominal)) === first)
    let larger = try #require(scratch.buffer(holding: RoomAudio.Scratch.frames(for: 4096, from: mic, to: wire)))
    #expect(larger !== first)
}
