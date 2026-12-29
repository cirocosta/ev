import AVFoundation
import EvKit
import EvVoice
import os

/// RoomSound callbacks cross the tap, render, socket and main threads.
/// Stopping closes both directions before the engine tears down.
final class MacSound: RoomSound {
    static let inputLevel = InputLevel()
    typealias Capture = @Sendable (UInt64, Data) -> Void

    private struct State: Sendable {
        var active = true
        var epoch: UInt64?
        var opened: UInt64 = 0
        var capture: Capture?
        var failure: (@Sendable (String) -> Void)?
        var interruption: (@Sendable () -> Void)?
    }

    private let graph: AudioGraph
    private let state = OSAllocatedUnfairLock(initialState: State())
    private let playout = Playout()
    private let voiced = OSAllocatedUnfairLock(initialState: 0.0)

    init(selected: Microphone?) {
        graph = AudioGraph(selected: selected)
    }

    var captured: Capture? {
        get { state.withLock { $0.capture } }
        set { state.withLock { $0.capture = newValue } }
    }

    var failed: (@Sendable (String) -> Void)? {
        get { state.withLock { $0.failure } }
        set { state.withLock { $0.failure = newValue } }
    }

    var interrupted: (@Sendable () -> Void)? {
        get { state.withLock { $0.interruption } }
        set { state.withLock { $0.interruption = newValue } }
    }

    var captureEpoch: UInt64? {
        get { state.withLock { $0.epoch } }
        set {
            state.withLock {
                guard $0.active, $0.epoch != newValue else { return }
                $0.epoch = newValue
                $0.opened = mach_absolute_time()
            }
        }
    }

    var isAvailable: Bool {
        state.withLock { $0.active }
    }

    var isSpeaking: Bool {
        Self.speaking(lastSound: voiced.withLock { $0 }, now: CACurrentMediaTime())
    }

    /// A pause for punctuation can outlast three polls. Keep Interrupt
    /// in place through it. A cut-in clears lastSound immediately.
    static func speaking(lastSound: Double, now: Double) -> Bool {
        lastSound > 0 && now - lastSound < 0.65
    }

    var summary: String {
        "queued=\(playout.waiting) missed=\(playout.shortfall.misses)"
    }

    func start() throws {
        guard isAvailable else { throw CancellationError() }
        guard let format = AVAudioFormat(standardFormatWithSampleRate: LiveRoom.sampleRate, channels: 1)
        else { throw SoundFailure.conversion }
        let speaker = AVAudioSourceNode(format: format) { [playout, voiced] _, _, frames, buffers in
            let out = UnsafeMutableAudioBufferListPointer(buffers)
            guard let samples = out.first?.mData?.assumingMemoryBound(to: Float.self) else { return noErr }
            let rms = playout.read(into: samples, count: Int(frames))
            let level = Loudness.level(rms: rms)
            if level > 0.08 {
                let now = CACurrentMediaTime()
                Loudness.shared.feed(level, at: now)
                voiced.withLockIfAvailable { $0 = now }
            }
            return noErr
        }
        try graph.start(speaker: speaker) { [weak self] source in
            guard let self else { throw CancellationError() }
            return try makeTap(source)
        } lost: { [weak self] in
            self?.lost()
        }
    }

    func stop() {
        state.withLock {
            $0.active = false
            $0.epoch = nil
            $0.capture = nil
            $0.interruption = nil
            $0.failure = nil
            flush()
        }
        graph.stop()
    }

    func lost() {
        let notify = interrupted
        stop()
        notify?()
    }

    func play(_ audio: Data) {
        state.withLock {
            if $0.active {
                playout.write(audio)
            }
        }
    }

    func flush() {
        playout.flush()
        voiced.withLock { $0 = 0 }
    }

    func makeTap(_ source: AVAudioFormat) throws -> AudioGraph.Tap {
        let input = try VoiceInput(source)
        return { [weak self] buffer, when in
            guard let self, when.isHostTimeValid,
                  let gate = state.withLockIfAvailable({ ($0.epoch, $0.opened) }),
                  let epoch = gate.0, when.hostTime >= gate.1 else { return }
            do {
                try input.convert(buffer, since: gate.1) { packet in
                    let send = state.withLock { $0.opened == gate.1 ? $0.capture : nil }
                    send?(epoch, packet)
                }
            } catch {
                let notify = failed
                stop()
                notify?(error.localizedDescription)
            }
        }
    }
}

/// Used by one tap, serially. No partial packet or resampler state
/// survives a mute, including the buffer that straddles an unmute.
final class VoiceInput: @unchecked Sendable {
    private let level = MacSound.inputLevel
    private let converter: AVAudioConverter
    private var packets = Packetizer()
    private let scratch: CaptureScratch
    private var opened: UInt64?

    init(_ source: AVAudioFormat) throws {
        guard let wire = AVAudioFormat(
            commonFormat: .pcmFormatInt16, sampleRate: LiveRoom.sampleRate, channels: 1, interleaved: true,
        ), let converter = AVAudioConverter(from: source, to: wire) else { throw SoundFailure.conversion }
        // Voice processing may present seven discrete channels on macOS.
        // Its automatic mono mix can select silence instead of channel 0.
        if source.channelCount > 1 {
            converter.channelMap = [0]
        }
        self.converter = converter
        scratch = CaptureScratch(format: wire, frames: CaptureScratch.frames(for: 1024, from: source, to: wire))
    }

    func convert(_ buffer: AVAudioPCMBuffer, since: UInt64, emit: (Data) -> Void) throws {
        if opened != since {
            opened = since
            packets.reset()
            converter.reset()
        }
        try samples(buffer) { packets.append($0, emit: emit) }
    }

    /// Dictation can send a final short buffer. Only rooms need fixed packets.
    func samples(_ buffer: AVAudioPCMBuffer, consume: (UnsafeBufferPointer<Int16>) -> Void) throws {
        let frames = CaptureScratch.frames(for: buffer.frameLength, from: buffer.format, to: scratch.format)
        guard let output = scratch.buffer(holding: frames) else { throw SoundFailure.conversion }
        var supplied = false
        var error: NSError?
        let status = converter.convert(to: output, error: &error) { _, result in
            if supplied {
                result.pointee = .noDataNow
                return nil
            }
            supplied = true
            result.pointee = .haveData
            return buffer
        }
        guard status != .error, error == nil, let pcm = output.int16ChannelData?[0] else {
            throw SoundFailure.conversion
        }
        level.hear(buffer)
        consume(UnsafeBufferPointer(start: pcm, count: Int(output.frameLength)))
    }

    /// Only a finished dictation should flush the converter. A Live Voice
    /// mute discards its tail so it cannot surface after unmuting.
    func drain(consume: (UnsafeBufferPointer<Int16>) -> Void) throws {
        while true {
            guard let output = scratch.buffer(holding: 1024) else { throw SoundFailure.conversion }
            var error: NSError?
            let status = converter.convert(to: output, error: &error) { _, result in
                result.pointee = .endOfStream
                return nil
            }
            guard status != .error, error == nil, let pcm = output.int16ChannelData?[0] else {
                throw SoundFailure.conversion
            }
            guard output.frameLength > 0 else { return }
            consume(UnsafeBufferPointer(start: pcm, count: Int(output.frameLength)))
        }
    }
}
