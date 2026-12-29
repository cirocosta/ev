import AVFoundation
import CoreAudio
import Foundation
import os

struct Microphone: Identifiable, Hashable, Sendable {
    let id: String
    let name: String

    static func list() throws -> [Self] {
        try AudioHardwareSystem.shared.devices.compactMap { device in
            guard try device.isAlive, try device.inputStreamConfiguration.contains(where: { $0.mNumberChannels > 0 })
            else { return nil }
            return try Self(id: device.uid, name: device.name)
        }.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    static func allow() async -> Bool {
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized: true
        case .notDetermined: await AVCaptureDevice.requestAccess(for: .audio)
        default: false
        }
    }
}

enum SoundFailure: LocalizedError {
    case missing, selection, route, conversion, processing

    var errorDescription: String? {
        switch self {
        case .missing: "No microphone is available. Check Sound in System Settings."
        case .selection: "The selected microphone is unavailable. Right-click the mic to choose another."
        case .route: "The audio devices changed. Start again to use the new devices."
        case .conversion: "Couldn’t convert the microphone audio. Try another microphone."
        case .processing: "These audio devices can’t use echo cancellation. Try another microphone."
        }
    }
}

/// Each press or call gets a fresh graph. The queue serializes setup and
/// teardown across calls. A stop closes the tap before queuing any work.
final class AudioGraph: @unchecked Sendable {
    typealias Tap = @Sendable (AVAudioPCMBuffer, AVAudioTime) -> Void
    typealias MakeTap = @Sendable (AVAudioFormat) throws -> Tap

    private static let setup = DispatchQueue(label: "ev.assistant.audio", qos: .userInitiated)
    private let stopped = OSAllocatedUnfairLock(initialState: false)
    private let selected: Microphone?
    private var engine: AVAudioEngine?
    private var route: Route?
    private var tapInstalled = false
    private var restartCount = 0
    private var observer: NSObjectProtocol?
    private var listeners: [(AudioObjectPropertyAddress, AudioObjectPropertyListenerBlock)] = []

    init(selected: Microphone?) {
        self.selected = selected
    }

    var active: Bool {
        !stopped.withLock { $0 }
    }

    func start(
        speaker: AVAudioSourceNode? = nil, tap: @escaping MakeTap, lost: @escaping @Sendable () -> Void,
    ) throws {
        try Self.setup.sync {
            guard active else { throw CancellationError() }
            do {
                let engine = AVAudioEngine()
                self.engine = engine
                let route = try Route(selected, duplex: speaker != nil)
                self.route = route
                // Voice processing uses the output format at the instant
                // it is enabled. Connect the speaker first (Desk, -10875).
                if let speaker {
                    engine.attach(speaker)
                    engine.connect(speaker, to: engine.mainMixerNode, format: speaker.outputFormat(forBus: 0))
                    do {
                        try engine.inputNode.setVoiceProcessingEnabled(true)
                    } catch {
                        throw SoundFailure.processing
                    }
                }
                try route.select(on: engine)
                try monitor(engine, tap: tap, lost: lost)
                try run(engine, tap: tap)
            } catch {
                tearDown()
                throw error
            }
        }
    }

    func stop() {
        let first = stopped.withLock {
            if $0 {
                return false
            }
            $0 = true
            return true
        }
        if first {
            Self.setup.async { self.tearDown() }
        }
    }

    private func tearDown() {
        if let observer {
            NotificationCenter.default.removeObserver(observer)
        }
        observer = nil
        for (var address, listener) in listeners {
            AudioObjectRemovePropertyListenerBlock(
                AudioObjectID(kAudioObjectSystemObject),
                &address,
                Self.setup,
                listener,
            )
        }
        listeners.removeAll()
        if tapInstalled {
            engine?.inputNode.removeTap(onBus: 0)
        }
        tapInstalled = false
        engine?.stop()
        engine = nil
        route = nil
    }

    private var format: AVAudioFormat?

    private func run(_ engine: AVAudioEngine, tap: MakeTap) throws {
        guard active, let route, try route.matches(selected) else { throw SoundFailure.route }
        let input = engine.inputNode
        let source = input.outputFormat(forBus: 0)
        guard source.sampleRate > 0, source.channelCount > 0 else { throw SoundFailure.missing }
        let deliver = try tap(source)
        format = source
        input.installTap(onBus: 0, bufferSize: 1024, format: source) { [weak self] buffer, time in
            guard self?.active == true else { return }
            deliver(buffer, time)
        }
        tapInstalled = true
        engine.prepare()
        guard active else { throw CancellationError() }
        try engine.start()
        guard active, try route.matches(selected) else { throw SoundFailure.route }
        try route.confirm(on: engine)
    }

    private func monitor(
        _ engine: AVAudioEngine, tap: @escaping MakeTap, lost: @escaping @Sendable () -> Void,
    ) throws {
        let check: @Sendable () -> Void = { [weak self] in
            guard let self, active, let engine = self.engine, let route else { return }
            do {
                guard try route.matches(selected) else { throw SoundFailure.route }
                try route.confirm(on: engine)
                let current = engine.inputNode.outputFormat(forBus: 0)
                if engine.isRunning, current == format {
                    return
                }
                // Voice processing can settle on another channel count
                // just after start. Rebuild only on the same devices.
                guard restartCount < 3 else { throw SoundFailure.route }
                restartCount += 1
                engine.stop()
                if tapInstalled {
                    engine.inputNode.removeTap(onBus: 0)
                }
                tapInstalled = false
                try run(engine, tap: tap)
            } catch {
                guard active else { return }
                stop()
                lost()
            }
        }
        observer = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil,
        ) { _ in Self.setup.async(execute: check) }
        // A default device change need not stop the engine.
        for selector in [
            kAudioHardwarePropertyDefaultInputDevice,
            kAudioHardwarePropertyDefaultOutputDevice,
            kAudioHardwarePropertyDevices,
        ] {
            var address = AudioObjectPropertyAddress(
                mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain,
            )
            let listener: AudioObjectPropertyListenerBlock = { _, _ in check() }
            guard AudioObjectAddPropertyListenerBlock(
                AudioObjectID(kAudioObjectSystemObject), &address, Self.setup, listener,
            ) == noErr else { throw SoundFailure.route }
            listeners.append((address, listener))
        }
    }
}

private struct Route: Equatable {
    let input: AudioDeviceID
    let output: AudioDeviceID?
    let explicit: Bool

    init(_ selected: Microphone?, duplex: Bool) throws {
        let system = AudioHardwareSystem.shared
        explicit = selected != nil
        if let selected {
            guard let device = try system.device(forUID: selected.id), try device.isAlive else {
                throw SoundFailure.selection
            }
            input = device.id
        } else {
            guard let device = try system.defaultInputDevice else { throw SoundFailure.missing }
            input = device.id
        }
        output = try duplex ? system.defaultOutputDevice?.id : nil
        guard !duplex || output != nil else { throw SoundFailure.route }
    }

    func matches(_ selected: Microphone?) throws -> Bool {
        try self == Route(selected, duplex: output != nil)
    }

    /// A per-engine selection must never change the system default.
    func select(on engine: AVAudioEngine) throws {
        guard explicit else { return }
        var device = input
        guard let unit = engine.inputNode.audioUnit,
              AudioUnitSetProperty(
                  unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0,
                  &device, UInt32(MemoryLayout.size(ofValue: device)),
              ) == noErr else { throw SoundFailure.selection }
        try confirm(on: engine)
    }

    func confirm(on engine: AVAudioEngine) throws {
        guard explicit else { return }
        var device: AudioDeviceID = 0
        var size = UInt32(MemoryLayout.size(ofValue: device))
        guard let unit = engine.inputNode.audioUnit,
              AudioUnitGetProperty(
                  unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0, &device, &size,
              ) == noErr, device == input else { throw SoundFailure.selection }
    }
}
