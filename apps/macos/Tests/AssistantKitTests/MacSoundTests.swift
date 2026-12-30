import AVFoundation
import CoreAudio
@testable import EvAssistant
import EvKit
import os
import Testing

private func microphone() throws -> AVAudioPCMBuffer {
    let layout = try #require(AVAudioChannelLayout(layoutTag: kAudioChannelLayoutTag_DiscreteInOrder | 7))
    let format = AVAudioFormat(standardFormatWithSampleRate: 48000, channelLayout: layout)
    let input = try #require(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 4800))
    input.frameLength = input.frameCapacity
    let channels = try #require(input.floatChannelData)
    for channel in 0 ..< 7 {
        channels[channel].update(repeating: channel == 0 ? 0.25 : 0, count: 4800)
    }
    return input
}

@Test func `a seven channel microphone emits only fresh 20 ms packets`() throws {
    let sound = MacSound(selected: nil)
    defer { sound.stop() }
    let packets = OSAllocatedUnfairLock(initialState: [(UInt64, Data)]())
    sound.captured = { epoch, data in packets.withLock { $0.append((epoch, data)) } }
    let input = try microphone()
    let tap = try sound.makeTap(input.format)
    let before = AVAudioTime(hostTime: mach_absolute_time())
    tap(input, before)
    sound.captureEpoch = 1
    tap(input, before)
    #expect(packets.withLock { $0.isEmpty })
    tap(input, AVAudioTime(hostTime: mach_absolute_time()))
    let count = packets.withLock { $0.count }
    #expect((4 ... 5).contains(count))
    let first = try #require(packets.withLock { $0.first })
    #expect(first.0 == 1)
    #expect(first.1.count == LiveRoom.samples * 2)
    let sample = first.1.withUnsafeBytes { $0.loadUnaligned(fromByteOffset: 256, as: Int16.self) }
    #expect(sample > 8000)
    sound.captureEpoch = nil
    let muted = AVAudioTime(hostTime: mach_absolute_time())
    tap(input, muted)
    sound.captureEpoch = 2
    tap(input, muted)
    #expect(packets.withLock { $0.count } == count)
    for channel in 0 ..< 7 {
        input.floatChannelData?[channel].update(repeating: 0, count: 4800)
    }
    tap(input, AVAudioTime(hostTime: mach_absolute_time()))
    let fresh = packets.withLock { $0.dropFirst(count) }
    #expect(!fresh.isEmpty)
    #expect(fresh.allSatisfy { $0.0 == 2 && $0.1.allSatisfy { $0 == 0 } })
}

@Test func `a short pause keeps Interrupt available but a cut does not`() {
    #expect(MacSound.speaking(lastSound: 1, now: 1.5))
    #expect(!MacSound.speaking(lastSound: 1, now: 1.75))
    #expect(!MacSound.speaking(lastSound: 0, now: 0.1))
}

@Test func `device loss shuts capture and playout before notification`() throws {
    let sound = MacSound(selected: nil)
    let interrupted = OSAllocatedUnfairLock(initialState: 0)
    sound.interrupted = {
        #expect(sound.captureEpoch == nil)
        #expect(!sound.isAvailable)
        interrupted.withLock { $0 += 1 }
    }
    sound.captured = { _, _ in Issue.record("late sound") }
    let input = try microphone()
    let tap = try sound.makeTap(input.format)
    sound.captureEpoch = 1
    sound.play(Data(count: 960))
    #expect(sound.summary.contains("queued=480 "))
    sound.lost()
    sound.captureEpoch = 2
    sound.play(Data(count: 960))
    tap(input, AVAudioTime(hostTime: mach_absolute_time()))
    #expect(sound.captureEpoch == nil)
    #expect(sound.summary.contains("queued=0 "))
    #expect(throws: CancellationError.self) { try sound.start() }
    sound.lost()
    #expect(interrupted.withLock { $0 } == 1)
}

@Test func `dictation stops accepting samples before the final arrives`() async throws {
    let capture = DictationCapture(selected: nil)
    let buffer = try microphone()
    buffer.frameLength = 2000
    let tap = try capture.makeTap(buffer.format)
    tap(buffer, AVAudioTime(hostTime: mach_absolute_time()))
    capture.finish()
    #expect(!capture.active)
    tap(buffer, AVAudioTime(hostTime: mach_absolute_time()))

    var reader = capture.audio.makeAsyncIterator()
    let pending = try await reader.next()
    let first = try #require(pending)
    #expect(first.count.isMultiple(of: 2))
    #expect((1900 ... 2000).contains(first.count))
    let sample = first.withUnsafeBytes { $0.loadUnaligned(fromByteOffset: 256, as: Int16.self) }
    #expect(sample > 8000)
    var count = first.count
    while let tail = try await reader.next() {
        count += tail.count
    }
    #expect(count == 2000)
}

@Test(arguments: [16000, 24000, 44100, 48000, 96000])
func `release drains the last 100 ms tap through the resampler`(rate: Int) async throws {
    let format = try #require(AVAudioFormat(standardFormatWithSampleRate: Double(rate), channels: 2))
    let frames = rate / 10
    let buffer = try #require(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)))
    buffer.frameLength = buffer.frameCapacity
    let channels = try #require(buffer.floatChannelData)
    channels[0].update(repeating: 0, count: frames)
    channels[1].update(repeating: 0, count: frames)
    // A sound only at the end catches a dropped tail padded with silence.
    channels[0].advanced(by: frames * 9 / 10).update(repeating: 0.25, count: frames / 10)
    let capture = DictationCapture(selected: nil)
    let tap = try capture.makeTap(format)
    tap(buffer, AVAudioTime(hostTime: mach_absolute_time()))
    capture.finish()
    tap(buffer, AVAudioTime(hostTime: mach_absolute_time()))
    var audio = Data()
    for try await data in capture.audio {
        audio.append(data)
    }
    try #require(audio.count == 4800)
    let last = audio.withUnsafeBytes { $0.loadUnaligned(fromByteOffset: 4700, as: Int16.self) }
    #expect(last > 8000)
}

@Test(arguments: [0, 1, 3, 10])
func `only Finish drains the last dictation tap`(count: Int) async throws {
    let buffer = try microphone()
    let capture = DictationCapture(selected: nil)
    let tap = try capture.makeTap(buffer.format)
    for _ in 0 ..< count {
        tap(buffer, AVAudioTime(hostTime: mach_absolute_time()))
    }
    capture.finish()
    var bytes = 0
    for try await data in capture.audio {
        bytes += data.count
    }
    #expect(bytes == count * 4800)
    #expect(throws: CancellationError.self) { _ = try capture.makeTap(buffer.format) }
}

@Test func `cancelling dictation skips the resampler tail`() async throws {
    let buffer = try microphone()
    let capture = DictationCapture(selected: nil)
    let tap = try capture.makeTap(buffer.format)
    tap(buffer, AVAudioTime(hostTime: mach_absolute_time()))
    var reader = capture.audio.makeAsyncIterator()
    #expect(try await reader.next() != nil)
    capture.stop(throwing: CancellationError())
    await #expect(throws: CancellationError.self) { _ = try await reader.next() }
}

@Test func `a stalled dictation writer stops capture instead of dropping words`() async throws {
    let capture = DictationCapture(selected: nil)
    let buffer = try microphone()
    let tap = try capture.makeTap(buffer.format)
    for _ in 0 ..< 80 {
        tap(buffer, AVAudioTime(hostTime: mach_absolute_time()))
    }
    #expect(!capture.active)
    await #expect(throws: (any Error).self) {
        for try await _ in capture.audio {}
    }
}

/// Explicitly opt in on a Mac with microphone access. Keep only packet
/// counts. No dictation stream, socket or provider is involved.
@Test(.enabled(if: ProcessInfo.processInfo.environment["EV_MAC_TEST_MICROPHONE"] == "1"))
func `local microphone release`() async throws {
    let process = try #require(try AudioHardwareSystem.shared.process(for: getpid()))
    for finish in [true, false] {
        try #require(try !process.isRunningInput)
        let capture = DictationCapture(selected: nil)
        defer { capture.stop(throwing: CancellationError()) }
        try capture.start()
        try await Task.sleep(for: .milliseconds(600))
        try #require(try process.isRunningInput)
        let release = ContinuousClock.now
        if finish {
            capture.finish()
        } else {
            capture.stop(throwing: CancellationError())
        }
        #expect(!capture.active)
        while try process.isRunningInput, release.duration(to: .now) < .seconds(1) {
            try await Task.sleep(for: .milliseconds(10))
        }
        try #require(try !process.isRunningInput)
        let elapsed = release.duration(to: .now)
        var packets = 0
        do {
            for try await data in capture.audio where !data.isEmpty {
                packets += 1
            }
            #expect(finish)
        } catch is CancellationError {
            #expect(!finish)
        }
        #expect(packets > 0)
        print("finish=\(finish) packets=\(packets) input stopped in \(elapsed)")
    }
}
