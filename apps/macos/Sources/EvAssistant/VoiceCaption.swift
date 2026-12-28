import AssistantKit
import EvKit
import EvVoice
import Foundation

typealias VoiceCaption = LiveRoom.Finals.Said

extension VoiceController {
    /// A journal event and the corresponding room snapshot can arrive
    /// in either order. Filter against the exact rows drawn this pass,
    /// even before onChange has retired their copies from the tail.
    func captions(for view: Conversation, page: UUID) -> [VoiceCaption] {
        guard owner == page else { return [] }
        let turn = call.said
        var lines = tail.held.filter { !view.voiceKeys.contains($0.key) }
        if let room = turn.identity {
            func append(_ id: String, _ text: String, mine: Bool) {
                let key = LiveRoom.LineKey(room: room, id: id)
                guard !text.isEmpty, !id.isEmpty, !view.voiceKeys.contains(key),
                      !lines.contains(where: { $0.key == key }) else { return }
                lines.append(VoiceCaption(key: key, text: text, mine: mine))
            }
            append(turn.mineLine, turn.mine, mine: true)
            append(turn.line, turn.voice, mine: false)
        }
        // The first sentence of the reply can finish before the question.
        // Room-local IDs t1, t2, ... count when a line began.
        var first = lines.startIndex
        while first < lines.endIndex {
            let room = lines[first].key.room
            let end = lines[first...].firstIndex { $0.key.room != room } ?? lines.endIndex
            lines[first ..< end].sort { $0.key.id.compare($1.key.id, options: .numeric) == .orderedAscending }
            first = end
        }
        return lines
    }
}
