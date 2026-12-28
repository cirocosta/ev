import AVFoundation
import EvKit
import EvVoice

typealias CodexRoom = EvVoice.CodexRoom

extension CodexRoom {
    /// `muted`: the person's word from a room before this one, kept from
    /// the start: whatever the server says of the new room, its
    /// microphone opens only once an Unmute is confirmed. `pacing` runs
    /// the microphone's sends; tests hold it.
    convenience init(
        link: any RoomLink, session: String, sound: any RoomSound = RoomAudio(),
        every: Duration = .milliseconds(150), diagnosing: Bool = HangWatch.enabled, muted: Bool = false,
        pacing: DispatchQueue = DispatchQueue(label: "ev.room.pace", qos: .userInteractive),
        allowed: @escaping @Sendable () async -> Bool = { await AVAudioApplication.requestRecordPermission() }
    ) {
        let trace = HangWatch.enabled ? RoomTrace(
            note: { HangWatch.note($0) }, dump: { HangWatch.dump($0) }
        ) : nil
        self.init(
            link: link, session: session, sound: sound, every: every,
            diagnosing: diagnosing, muted: muted, pacing: pacing, trace: trace, allowed: allowed
        )
    }
}
