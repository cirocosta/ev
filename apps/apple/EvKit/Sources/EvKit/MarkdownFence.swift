import Foundation

/// The fence grammar shared with readers that recognize additional blocks.
struct MarkdownFence {
    let language: String
    let marker: Character
    let width: Int
    let offset: Int
    /// Its lines so far, joined as they come: an open fence's block is
    /// made again with each token, and joining them each time cost the
    /// length of the code.
    var text: String?

    init?(_ raw: String, offset: Int) {
        let indent = raw.utf8.prefix(while: { $0 == 32 }).count
        guard indent <= 3 else { return nil }
        let line = raw.dropFirst(indent)
        guard let marker = line.first, marker == "`" || marker == "~" else { return nil }
        let width = line.prefix(while: { $0 == marker }).count
        guard width >= 3 else { return nil }
        let info = line.dropFirst(width)
        guard marker != "`" || !info.contains("`") else { return nil }
        language = info.split(whereSeparator: \.isWhitespace).first.map(String.init) ?? ""
        self.marker = marker
        self.width = width
        self.offset = offset + indent
    }

    func closes(with raw: String) -> Bool {
        let indent = raw.utf8.prefix(while: { $0 == 32 }).count
        guard indent <= 3, raw.utf8.dropFirst(indent).first != 9 else { return false }
        let line = raw.trimmingCharacters(in: .whitespaces)
        return line.count >= width && line.allSatisfy { $0 == marker }
    }

    mutating func append(_ line: String) {
        if text == nil {
            text = line
        } else {
            text?.append("\n")
            text?.append(line)
        }
    }

    func block(closed: Bool) -> MarkdownBlock {
        let text = text ?? ""
        let format = language.lowercased()
        if closed, format == "mermaid" || format == "svg" {
            return .visual(language: format, text: text, offset: offset)
        }
        return .code(language: language, text: text)
    }
}
