import AVFoundation
@testable import ev
import EvKit
import Foundation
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

/// Tap callbacks can split packets anywhere. Changing mute epoch drops
/// any incomplete packet, and emitted packets own their bytes.
@Test func packetsSpanCallbacksButNeverCaptureEpochs() {
    let size = LiveRoom.samples
    let samples = (0 ..< 3 * size + 50).map { Int16(truncatingIfNeeded: $0 * 395) }
    var packetizer = RoomAudio.Packetizer()
    var received: [Data] = []

    let counts = [0 ..< 0, 0 ..< 1, 1 ..< size, size ..< samples.count].map { range in
        samples[range].withUnsafeBufferPointer { input in
            packetizer.append(input) { received.append($0) }
        }
    }
    #expect(counts == [0, 0, 1, 2])
    packetizer.reset()
    let next = [Int16](repeating: -7, count: size)
    let first = next.prefix(10).withUnsafeBufferPointer { input in
        packetizer.append(input) { received.append($0) }
    }
    let second = next.dropFirst(10).withUnsafeBufferPointer { input in
        packetizer.append(input) { received.append($0) }
    }
    #expect(first == 0 && second == 1)

    let expected = (0 ..< 3).map { packet in
        samples[(packet * size) ..< ((packet + 1) * size)].withUnsafeBytes { Data($0) }
    } + [next.withUnsafeBytes { Data($0) }]
    #expect(received == expected)
}
