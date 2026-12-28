import EvKit
import EvVoice

typealias LiveVoice = VoiceCall<EvClient>
typealias Loudness = EvVoice.Loudness

#if DEBUG
    typealias RoomDemo = EvVoice.RoomDemo
#endif

extension VoiceCall where Endpoint == EvClient {
    convenience init(rooms: @escaping Rooms = { CodexRoom(link: ServerLink(client: $0), session: $1, muted: $2) }) {
        self.init(prepare: {
            if let other = Dictation.shared.owner {
                Dictation.shared.cancel(owner: other)
            }
        }, bothSides: true, rooms: rooms)
    }
}
