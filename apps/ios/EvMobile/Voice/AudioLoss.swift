import AVFoundation

/// Tells a room when the system takes its sound away: another app or a
/// call interrupts the audio session, or the media services restart and
/// every engine with them. The end of an interruption is not waited for:
/// the system may never say it, and a room that lost its sound is over.
final class AudioLoss: @unchecked Sendable {
    private let center: NotificationCenter
    private var watching: [NSObjectProtocol] = []

    init(
        center: NotificationCenter = .default,
        session: AnyObject? = AVAudioSession.sharedInstance(),
        lost: @escaping @Sendable () -> Void
    ) {
        self.center = center
        watching = [AVAudioSession.interruptionNotification, AVAudioSession.mediaServicesWereResetNotification]
            .map { name in
                center.addObserver(forName: name, object: session, queue: nil) { note in
                    if Self.loses(note) {
                        lost()
                    }
                }
            }
    }

    deinit {
        watching.forEach(center.removeObserver)
    }

    /// Whether the note takes the room's sound away.
    static func loses(_ note: Notification) -> Bool {
        switch note.name {
        case AVAudioSession.mediaServicesWereResetNotification:
            return true
        case AVAudioSession.interruptionNotification:
            let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
            return raw.flatMap(AVAudioSession.InterruptionType.init) == .began
        default:
            return false
        }
    }
}
