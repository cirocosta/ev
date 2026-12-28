import AVFoundation
import EvVoice
import Synchronization

/// Wake resting meters once per onset. The tap never waits for AppKit and
/// never takes ownership of a view. Build the source before the tap starts.
final class InputLevel: Sendable {
    static let quiet = 0.008
    private let envelope = Loudness()
    private let armed = Atomic(false)
    private let signal = DispatchSource.makeUserDataOrSource(queue: .main)
    @MainActor private var resting = NSHashTable<VoiceMeter.Meter>.weakObjects()

    init() {
        signal.setEventHandler { [weak self] in
            MainActor.assumeIsolated { self?.wake() }
        }
        signal.activate()
    }

    func value(at time: Double) -> Double {
        envelope.value(at: time)
    }

    func hear(_ buffer: AVAudioPCMBuffer) {
        if let level = Loudness.level(of: buffer) {
            feed(level)
        }
    }

    func feed(_ level: Double) {
        guard envelope.feed(level), level >= Self.quiet, armed.load(ordering: .acquiring),
              armed.exchange(false, ordering: .acquiringAndReleasing) else { return }
        signal.or(data: 1)
    }

    @MainActor func pause(_ meter: VoiceMeter.Meter, at time: Double) {
        resting.add(meter)
        armed.store(true, ordering: .releasing)
        // A tap may have completed between the last display sample and arming.
        if value(at: time) < Self.quiet {
            meter.link?.isPaused = true
        } else {
            wake()
        }
    }

    @MainActor func remove(_ meter: VoiceMeter.Meter) {
        resting.remove(meter)
        if resting.anyObject == nil {
            armed.store(false, ordering: .releasing)
        }
    }

    @MainActor private func wake() {
        armed.store(false, ordering: .releasing)
        let meters = resting.allObjects
        resting.removeAllObjects()
        for meter in meters {
            meter.resumeInput()
        }
    }
}
