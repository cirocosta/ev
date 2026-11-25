import AVFoundation

/// The live rooms holding the process's one audio session. The system
/// session is shared, so it is given back only when the last room lets
/// go, and taking it and giving it back are one step each under one lock:
/// an old room's teardown, paused between deciding it was the last and
/// deactivating, cannot take the session from the room that followed it
/// (#1563). Called on each room's setup queue, never on the audio thread.
final class AudioHolds: @unchecked Sendable {
    static let shared = AudioHolds { active in
        try AVAudioSession.sharedInstance().setActive(
            active, options: active ? [] : .notifyOthersOnDeactivation
        )
    }

    private let lock = NSLock()
    private var holders = 0
    private let activate: (Bool) throws -> Void

    init(activate: @escaping (Bool) throws -> Void) {
        self.activate = activate
    }

    /// Activates the session and counts the caller as holding it.
    func acquire() throws {
        lock.lock()
        defer { lock.unlock() }
        try activate(true)
        holders += 1
    }

    /// The caller lets go; the last to do so deactivates the session.
    func release() {
        lock.lock()
        defer { lock.unlock() }
        holders -= 1
        if holders == 0 {
            try? activate(false)
        }
    }
}
