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
        var lines = tail.held.filter { !view.voiceKeys.contains($0.key) }
        for line in call.partials where !view.voiceKeys.contains(line.key) {
            if !lines.contains(where: { $0.key == line.key }) {
                lines.append(line)
            }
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
