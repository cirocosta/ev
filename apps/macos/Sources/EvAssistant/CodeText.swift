import SwiftUI

/// The text of a code block. A growing block is drawn in parts, so an
/// update lays out its last lines again instead of all of them. A saved
/// block is one text, which a selection can cross.
struct CodeText: View {
    static let partLines = 50
    /// The space a bubble puts between the lines of one text.
    static let lineSpacing: CGFloat = 3

    let text: String
    let streaming: Bool

    var body: some View {
        if streaming {
            let parts = Self.parts(of: text)
            VStack(alignment: .leading, spacing: Self.lineSpacing) {
                ForEach(parts.indices, id: \.self) { Self.code(parts[$0]) }
            }
        } else {
            Self.code(text[...])
        }
    }

    private static func code(_ text: Substring) -> some View {
        Text(text).font(.system(size: 13, design: .monospaced)).fixedSize()
    }

    /// The lines of `text` in parts that stay the same as it grows. A part
    /// neither starts nor ends with an empty line: a text measures those
    /// differently at its edges.
    static func parts(of text: String) -> [Substring] {
        let newline = UInt8(ascii: "\n")
        let bytes = text.utf8
        var parts: [Substring] = []
        var (start, line, lines) = (bytes.startIndex, bytes.startIndex, 0)
        while let end = bytes[line...].firstIndex(of: newline) {
            let next = bytes.index(after: end)
            lines += 1
            if lines >= partLines, end > line, next < bytes.endIndex, bytes[next] != newline {
                parts.append(text[start ..< end])
                (start, lines) = (next, 0)
            }
            line = next
        }
        parts.append(text[start...])
        return parts
    }
}
