import AVFoundation
import EvKit
import os

/// What a live room has still to play: sound that arrived and was not yet
/// heard. Written as packets arrive, read by the speaker once for every
/// buffer it renders, so it is a lock around a ring and nothing more.
///
/// It holds little on purpose. Sound that waited is late: when more than
/// `most` is queued the oldest goes, so a stall is heard as a skip and
/// never as the room falling seconds behind.
final class Playout: Sendable {
    /// The most that waits: 600 ms.
    static let most = 14400

    private struct Ring {
        var samples = [Int16](repeating: 0, count: Playout.most)
        var head = 0
        var count = 0
    }

    private let state = OSAllocatedUnfairLock(initialState: Ring())

    var waiting: Int {
        state.withLock { $0.count }
    }

    /// Queues signed 16-bit little-endian samples.
    func write(_ audio: Data) {
        let samples = audio.withUnsafeBytes { Array($0.bindMemory(to: Int16.self)) }
        state.withLock { ring in
            for sample in samples {
                if ring.count == Self.most {
                    ring.head = (ring.head + 1) % Self.most
                    ring.count -= 1
                }
                ring.samples[(ring.head + ring.count) % Self.most] = Int16(littleEndian: sample)
                ring.count += 1
            }
        }
    }

    /// Drops what waits: the person cut in, or the room is over.
    func flush() {
        state.withLock { $0.count = 0 }
    }

    /// Fills `out` with what waits and silence after it; returns how loud
    /// what it gave is, as a root-mean-square amplitude. Never waits: it
    /// is called by the speaker, and a buffer that finds the lock taken is
    /// silence.
    func read(into out: UnsafeMutablePointer<Float>, count: Int) -> Double {
        // a pointer into the speaker's own buffer, used only inside this call.
        nonisolated(unsafe) let out = out
        let level = state.withLockIfAvailable { ring -> Double in
            let given = min(count, ring.count)
            var sum = 0.0
            for i in 0 ..< given {
                let value = Float(ring.samples[(ring.head + i) % Self.most]) / 32768
                out[i] = value
                sum += Double(value * value)
            }
            for i in given ..< count {
                out[i] = 0
            }
            ring.head = (ring.head + given) % Self.most
            ring.count -= given
            return given > 0 ? (sum / Double(given)).squareRoot() : 0
        }
        if level == nil {
            for i in 0 ..< count {
                out[i] = 0
            }
        }
        return level ?? 0
    }
}

/// The phone's side of a live room's sound: its microphone, cut into the
/// packets the room takes, and its speaker, fed with the packets the room
/// gives. The system cancels the speaker's sound out of the microphone, so
/// the room does not hear itself.
final class RoomAudio: @unchecked Sendable {
    /// What the room speaks and hears: 24 kHz, one channel.
    private static let wire = AVAudioFormat(
        commonFormat: .pcmFormatInt16, sampleRate: LiveRoom.sampleRate, channels: 1, interleaved: true
    )
    private static let speaker = AVAudioFormat(standardFormatWithSampleRate: LiveRoom.sampleRate, channels: 1)

    private let engine = AVAudioEngine()
    private let playout = Playout()
    private var player: AVAudioSourceNode?
    private var converter: AVAudioConverter?
    /// Microphone sound not yet a whole packet; the tap's thread only.
    private var pending = Data()
    private let shut = OSAllocatedUnfairLock(initialState: false)
    /// When the speaker last gave sound that could be heard.
    private let voiced = OSAllocatedUnfairLock(initialState: 0.0)
    /// One packet of microphone sound, on the tap's thread.
    var captured: (@Sendable (Data) -> Void)?

    /// The microphone is held shut: nothing is captured.
    var muted: Bool {
        get { shut.withLock { $0 } }
        set { shut.withLock { $0 = newValue } }
    }

    /// The room is speaking: its sound was heard a moment ago. The server
    /// sends packets all the time, of silence too, so only the sound
    /// itself says whether anything is being said.
    var isSpeaking: Bool {
        CACurrentMediaTime() - voiced.withLock { $0 } < 0.4
    }

    func start() throws {
        guard let wire = Self.wire, let speaker = Self.speaker else { throw Failure.format }
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.playAndRecord, mode: .voiceChat, options: [.defaultToSpeaker, .allowBluetoothHFP])
        try session.setActive(true)
        do {
            let input = engine.inputNode
            try input.setVoiceProcessingEnabled(true)
            let playout = playout
            let voiced = voiced
            let player = AVAudioSourceNode(format: speaker) { _, _, frames, buffers in
                let out = UnsafeMutableAudioBufferListPointer(buffers)
                guard let samples = out.first?.mData?.assumingMemoryBound(to: Float.self) else { return noErr }
                let rms = playout.read(into: samples, count: Int(frames))
                // the voice shows in the room's ring, as the person's does.
                let level = Loudness.level(rms: rms)
                if level > 0.08 {
                    Loudness.shared.feed(level)
                    let now = CACurrentMediaTime()
                    voiced.withLockIfAvailable { $0 = now }
                }
                return noErr
            }
            self.player = player
            engine.attach(player)
            engine.connect(player, to: engine.mainMixerNode, format: speaker)
            if ProcessInfo.processInfo.environment["EV_ROOM_SILENT"] != nil {
                // for a check that must not speak in the room it runs in.
                engine.mainMixerNode.outputVolume = 0
            }
            let format = input.outputFormat(forBus: 0)
            guard format.sampleRate > 0, let converter = AVAudioConverter(from: format, to: wire) else {
                throw Failure.format
            }
            self.converter = converter
            input.installTap(onBus: 0, bufferSize: 1024, format: format) { [weak self] buffer, _ in
                self?.heard(buffer, as: wire)
            }
            engine.prepare()
            try engine.start()
        } catch {
            stop()
            throw error
        }
    }

    func stop() {
        captured = nil
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
        playout.flush()
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    /// Queues one packet's sound for the speaker.
    func play(_ audio: Data) {
        playout.write(audio)
    }

    /// Drops what the speaker has not yet played.
    func flush() {
        playout.flush()
    }

    private func heard(_ buffer: AVAudioPCMBuffer, as wire: AVAudioFormat) {
        guard !muted, let converter, let captured else {
            pending.removeAll(keepingCapacity: true)
            return
        }
        Loudness.shared.hear(buffer)
        let ratio = wire.sampleRate / buffer.format.sampleRate
        let capacity = AVAudioFrameCount(Double(buffer.frameLength) * ratio) + 32
        guard let out = AVAudioPCMBuffer(pcmFormat: wire, frameCapacity: capacity) else { return }
        var given = false
        var failure: NSError?
        converter.convert(to: out, error: &failure) { _, status in
            if given {
                status.pointee = .noDataNow
                return nil
            }
            given = true
            status.pointee = .haveData
            return buffer
        }
        guard failure == nil, out.frameLength > 0, let samples = out.int16ChannelData?[0] else { return }
        pending.append(UnsafeBufferPointer(start: samples, count: Int(out.frameLength)))
        let size = LiveRoom.samples * 2
        while pending.count >= size {
            captured(Data(pending.prefix(size)))
            pending.removeFirst(size)
        }
    }

    enum Failure: LocalizedError {
        case format

        var errorDescription: String? {
            "This device's microphone could not be set up for live voice."
        }
    }
}
