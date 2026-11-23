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
    private var changes: NSObjectProtocol?
    /// This room took the audio session; `setup` only.
    private var up = false
    /// Where the engine is joined, started and stopped: one thing at a time.
    private let setup = DispatchQueue(label: "ev.room.audio")
    /// Microphone sound not yet a whole packet; the tap's thread only.
    private var pending = Data()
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

    /// The rooms whose sound is up: the audio session is given back only
    /// when the last one is down, so an old room's teardown never takes
    /// the session from the room that followed it.
    private static let live = OSAllocatedUnfairLock(initialState: 0)
    /// Set at the moment of End, on any thread: nothing is started or
    /// started again after it, whatever was already under way.
    private let ended = OSAllocatedUnfairLock(initialState: false)
    /// The engine stopped for a change of route and could not be started
    /// again: the room is silent, and says so rather than stay joined.
    var failed: (@Sendable (String) -> Void)?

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
        try session.setActive(true)
        Self.live.withLock { $0 += 1 }
        up = true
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
        guard let player, !ended.withLock({ $0 }) else { return }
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
        // the tap owns its converter: a restart makes another of each.
        nonisolated(unsafe) let mine = converter
        input.installTap(onBus: 0, bufferSize: 1024, format: format) { [weak self] buffer, _ in
            self?.heard(buffer, with: mine, as: wire)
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

    /// On `setup` only.
    private func takeDown() {
        if let changes {
            NotificationCenter.default.removeObserver(changes)
        }
        changes = nil
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
        guard up else { return }
        up = false
        // the session goes back only when no other room holds it.
        if Self.live.withLock({ $0 -= 1; return $0 }) == 0 {
            try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        }
    }

    /// Queues one packet's sound for the speaker.
    func play(_ audio: Data) {
        guard !ended.withLock({ $0 }) else { return }
        tally.withLock { $0.queued += 1 }
        playout.write(audio)
    }

    /// Drops what the speaker has not yet played.
    func flush() {
        playout.flush()
    }

    private func heard(_ buffer: AVAudioPCMBuffer, with converter: AVAudioConverter, as wire: AVAudioFormat) {
        tally.withLock { $0.taps += 1 }
        let epoch = captureEpoch
        if pendingEpoch != epoch {
            pending.removeAll(keepingCapacity: true)
            converter.reset()
            pendingEpoch = epoch
        }
        guard let epoch, !ended.withLock({ $0 }), let captured else { return }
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
        guard failure == nil, out.frameLength > 0, let samples = out.int16ChannelData?[0] else {
            tally.withLock { $0.refused += 1 }
            return
        }
        let heard = UnsafeBufferPointer(start: samples, count: Int(out.frameLength))
        let peak = Double(heard.reduce(0) { max($0, abs(Int32($1))) }) / 32768
        pending.append(heard)
        let size = LiveRoom.samples * 2
        var made = 0
        while pending.count >= size {
            captured(epoch, Data(pending.prefix(size)))
            pending.removeFirst(size)
            made += 1
        }
        let count = made
        tally.withLock {
            $0.packets += count
            $0.loudest = max($0.loudest, peak)
        }
    }

    enum Failure: LocalizedError {
        case format

        var errorDescription: String? {
            "This device's microphone could not be set up for live voice."
        }
    }
}
