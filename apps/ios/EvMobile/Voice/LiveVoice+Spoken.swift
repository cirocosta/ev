import EvKit
import Foundation

extension LiveVoice {
    /// An answer as it is said: its prose, without the marks of Markdown,
    /// and without code, which is for reading.
    nonisolated static func spoken(_ answer: String) -> String {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        let plain = { (text: String) in
            (try? AttributedString(markdown: text, options: options)).map { String($0.characters) } ?? text
        }
        var parts: [String] = []
        for block in MarkdownBlock.parse(answer) {
            switch block {
            case let .heading(_, text), let .paragraph(text), let .quote(text): parts.append(plain(text))
            case let .list(items): parts.append(contentsOf: items.map { plain($0.text) })
            case .code: parts.append("There is code on screen.")
            case .visual: parts.append("There is a diagram on screen.")
            case .rule: break
            // a table read aloud is its rows, each cell after its column.
            case let .table(header, rows, _, _):
                for row in rows {
                    parts.append(zip(header, row).filter { !$0.1.isEmpty }.map { "\(plain($0.0)): \(plain($0.1))" }
                        .joined(separator: ". "))
                }
            }
        }
        return parts.joined(separator: "\n")
    }
}
