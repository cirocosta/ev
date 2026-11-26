import AVFoundation
import EvKit
import os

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
    private var changes: NSObjectProtocol?
    /// Watches for the system taking the sound away; `setup` only.
    private var loss: AudioLoss?
    private let availability = OSAllocatedUnfairLock(initialState: true)
    /// This room took the audio session; `setup` only.
    private var up = false
    /// Where the engine is joined, started and stopped: one thing at a time.
    private let setup = DispatchQueue(label: "ev.room.audio")
    /// Microphone sound not yet a whole packet; the tap's thread only.
    private var packets = Packetizer()
    private var pendingEpoch: UInt64?
    private let captureFence = OSAllocatedUnfairLock<UInt64?>(initialState: nil)
    /// When the speaker last gave sound that could be heard.
    private let voiced = OSAllocatedUnfairLock(initialState: 0.0)
    /// What the sound did so far, for the record: a room that joins and
    /// then hears or says nothing shows here which half is missing.
    struct Tally: Sendable {
        var taps = 0
        var refused = 0
        var packets = 0
        var loudest = 0.0
        var queued = 0
        var rendered = 0
        var format = ""
        var restarts = 0
    }

    private let tally = OSAllocatedUnfairLock(initialState: Tally())

    var counted: Tally {
        tally.withLock { $0 }
    }

    /// How often the speaker went without sound, and why.
    var shortfall: Playout.Shortfall {
        playout.shortfall
    }

    var isRunning: Bool {
        engine.isRunning
    }

    /// One packet of microphone sound, on the tap's thread.
    var captured: (@Sendable (UInt64, Data) -> Void)?

    /// The microphone is held shut: nothing is captured.
    var captureEpoch: UInt64? {
        get { captureFence.withLock { $0 } }
        set { captureFence.withLock { $0 = newValue } }
    }

    /// The room is speaking: its sound was heard a moment ago. The server
    /// sends packets all the time, of silence too, so only the sound
    /// itself says whether anything is being said.
    var isSpeaking: Bool {
        CACurrentMediaTime() - voiced.withLock { $0 } < 0.4
    }

    /// Set at the moment of End, on any thread: nothing is started or
    /// started again after it, whatever was already under way.
    private let ended = OSAllocatedUnfairLock(initialState: false)
    /// The engine stopped for a change of route and could not be started
    /// again: the room is silent, and says so rather than stay joined.
    var failed: (@Sendable (String) -> Void)?
    var interrupted: (@Sendable () -> Void)?

    /// False from the moment the system interrupts the audio session or
    /// resets its media services: the engine is not started again.
    var isAvailable: Bool {
        availability.withLock { $0 }
    }

    /// Brings the microphone and speaker up. Everything that touches the
    /// audio session or the engine, here and after, runs on `setup`: a
    /// start, a restart for a change of route, and the teardown never
    /// overlap, and none of it is on the main actor.
    func start() throws {
        try setup.sync { try bringUp() }
    }

    private func bringUp() throws {
        guard !ended.withLock({ $0 }) else { return }
        guard let wire = Self.wire, let speaker = Self.speaker else { throw Failure.format }
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.playAndRecord, mode: .voiceChat, options: [.defaultToSpeaker, .allowBluetoothHFP])
        // the microphone's sound in small pieces: the room takes it 20 ms
        // at a time, and what arrives in one large piece arrives late.
        try? session.setPreferredIOBufferDuration(0.01)
        try AudioHolds.shared.acquire()
        up = true
        loss = AudioLoss { [weak self] in self?.lose() }
        do {
            let input = engine.inputNode
            if ProcessInfo.processInfo.environment["EV_ROOM_NOVP"] == nil {
                try input.setVoiceProcessingEnabled(true)
            }
            let playout = playout
            let voiced = voiced
            let tally = tally
            let player = AVAudioSourceNode(format: speaker) { _, _, frames, buffers in
                let out = UnsafeMutableAudioBufferListPointer(buffers)
                guard let samples = out.first?.mData?.assumingMemoryBound(to: Float.self) else { return noErr }
                let rms = playout.read(into: samples, count: Int(frames))
                tally.withLockIfAvailable { $0.rendered += 1 }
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
            // the system stops the engine when the route or its format
            // changes, as it does when voice processing comes on: an
            // engine that is not started again plays and hears nothing.
            changes = NotificationCenter.default.addObserver(
                forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil
            ) { [weak self] _ in
                self?.setup.async {
                    guard let self, !self.ended.withLock({ $0 }) else { return }
                    self.tally.withLock { $0.restarts += 1 }
                    do {
                        try self.run(wire: wire, speaker: speaker)
                    } catch {
                        self.failed?("Live voice lost its microphone or speaker: \(error.localizedDescription)")
                    }
                }
            }
            try run(wire: wire, speaker: speaker)
        } catch {
            takeDown()
            throw error
        }
    }

    /// Joins the nodes for the formats the hardware has now, and starts.
    /// On `setup` only.
    private func run(wire: AVAudioFormat, speaker: AVAudioFormat) throws {
        guard let player, !ended.withLock({ $0 }), isAvailable else { return }
        let input = engine.inputNode
        input.removeTap(onBus: 0)
        engine.connect(player, to: engine.mainMixerNode, format: speaker)
        if ProcessInfo.processInfo.environment["EV_ROOM_SILENT"] != nil {
            // for a check that must not speak in the room it runs in.
            engine.mainMixerNode.outputVolume = 0
        }
        let format = input.outputFormat(forBus: 0)
        guard format.sampleRate > 0, let converter = AVAudioConverter(from: format, to: wire) else {
            throw Failure.format
        }
        let speakerFormat = engine.outputNode.outputFormat(forBus: 0)
        tally.withLock {
            $0.format = "in \(Int(format.sampleRate))Hz x\(format.channelCount) "
                + "out \(Int(speakerFormat.sampleRate))Hz x\(speakerFormat.channelCount)"
        }
        // the tap owns its converter and its output buffer: a restart makes
        // another of each.
        nonisolated(unsafe) let mine = converter
        // made at the size of the tap's nominal callback, so even the first
        // callback converts into a buffer that already exists.
        let scratch = Scratch(format: wire, frames: Scratch.frames(for: 1024, from: format, to: wire))
        input.installTap(onBus: 0, bufferSize: 1024, format: format) { [weak self] buffer, _ in
            self?.heard(buffer, with: mine, into: scratch)
        }
        engine.prepare()
        try engine.start()
    }

    /// Ends the sound: marked at once, so nothing more is captured, played
    /// or started; the engine and the session come down on `setup`, after
    /// whatever start was under way, and never on the caller's thread.
    func stop() {
        ended.withLock { $0 = true }
        captured = nil
        playout.flush()
        setup.async { [self] in takeDown() }
    }

    /// The system took the sound: capture shuts and playback is dropped
    /// here, on the notification's thread, before the room hears of it.
    private func lose() {
        availability.withLock { $0 = false }
        captureEpoch = nil
        playout.flush()
        interrupted?()
    }

    /// On `setup` only.
    private func takeDown() {
        loss = nil
        if let changes {
            NotificationCenter.default.removeObserver(changes)
        }
        changes = nil
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
        guard up else { return }
        up = false
        AudioHolds.shared.release()
    }

    /// Queues one packet's sound for the speaker.
    func play(_ audio: Data) {
        guard !ended.withLock({ $0 }), isAvailable else { return }
        tally.withLock { $0.queued += 1 }
        playout.write(audio)
    }

    /// Drops what the speaker has not yet played.
    func flush() {
        playout.flush()
    }

    private func heard(_ buffer: AVAudioPCMBuffer, with converter: AVAudioConverter, into scratch: Scratch) {
        let wire = scratch.format
        tally.withLock { $0.taps += 1 }
        let epoch = captureEpoch
        if pendingEpoch != epoch {
            packets.reset()
            converter.reset()
            pendingEpoch = epoch
        }
        guard let epoch, !ended.withLock({ $0 }), isAvailable, let captured else { return }
        Loudness.shared.hear(buffer)
        let capacity = Scratch.frames(for: buffer.frameLength, from: buffer.format, to: wire)
        guard let out = scratch.buffer(holding: capacity) else { return }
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
        guard failure == nil, out.frameLength > 0, let samples = out.int16ChannelData?[0] else {
            tally.withLock { $0.refused += 1 }
            return
        }
        let heard = UnsafeBufferPointer(start: samples, count: Int(out.frameLength))
        let peak = Double(heard.reduce(0) { max($0, abs(Int32($1))) }) / 32768
        let count = packets.append(heard) { captured(epoch, $0) }
        tally.withLock {
            $0.packets += count
            $0.loudest = max($0.loudest, peak)
        }
    }

    /// Keeps just the incomplete packet between tap callbacks. Complete
    /// packets copy out of the converter's buffer directly.
    struct Packetizer {
        private static let size = LiveRoom.samples * MemoryLayout<Int16>.stride
        private var partial = Data(count: size)
        private var held = 0

        mutating func reset() {
            held = 0
        }

        @discardableResult
        mutating func append(_ samples: UnsafeBufferPointer<Int16>, emit: (Data) -> Void) -> Int {
            let bytes = UnsafeRawBufferPointer(samples)
            guard let start = bytes.baseAddress, !bytes.isEmpty else { return 0 }
            var offset = 0
            var count = 0
            if held > 0 {
                offset = min(Self.size - held, bytes.count)
                hold(UnsafeRawBufferPointer(rebasing: bytes.prefix(offset)))
                guard held == Self.size else { return 0 }
                emit(partial.withUnsafeBytes { Data($0) })
                held = 0
                count = 1
            }
            while bytes.count - offset >= Self.size {
                emit(Data(bytes: start + offset, count: Self.size))
                offset += Self.size
                count += 1
            }
            if offset < bytes.count {
                hold(UnsafeRawBufferPointer(rebasing: bytes.suffix(from: offset)))
            }
            return count
        }

        private mutating func hold(_ bytes: UnsafeRawBufferPointer) {
            let space = held ..< (held + bytes.count)
            partial.withUnsafeMutableBytes { (buffer: UnsafeMutableRawBufferPointer) in
                UnsafeMutableRawBufferPointer(rebasing: buffer[space]).copyBytes(from: bytes)
            }
            held += bytes.count
        }
    }

    /// The converted sound of one tap callback: one buffer, made with the
    /// tap and used again by every callback after, so steady-state capture
    /// does not allocate a PCM buffer per callback (each packet's Data still
    /// does). It grows only if a callback is larger than any before. Only the
    /// tap's thread touches it.
    final class Scratch: @unchecked Sendable {
        let format: AVAudioFormat
        private var reused: AVAudioPCMBuffer?

        init(format: AVAudioFormat, frames: AVAudioFrameCount = 0) {
            self.format = format
            if frames > 0 {
                reused = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames)
            }
        }

        /// The output frames a callback of `frames` input frames can need,
        /// with headroom for the converter's resampling state.
        static func frames(
            for frames: AVAudioFrameCount, from input: AVAudioFormat, to wire: AVAudioFormat
        ) -> AVAudioFrameCount {
            AVAudioFrameCount(Double(frames) * wire.sampleRate / input.sampleRate) + 32
        }

        func buffer(holding frames: AVAudioFrameCount) -> AVAudioPCMBuffer? {
            if let reused, reused.frameCapacity >= frames {
                reused.frameLength = 0
                return reused
            }
            reused = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames)
            return reused
        }
    }

    enum Failure: LocalizedError {
        case format

        var errorDescription: String? {
            "This device's microphone could not be set up for live voice."
        }
    }
}
