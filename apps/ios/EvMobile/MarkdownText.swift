import SwiftUI

/// Renders the Markdown a model writes: headings, lists, quotes, fenced
/// code and tables as text, with inline styling from AttributedString.
struct MarkdownText: View {
    let source: String

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(Array(MarkdownBlock.parse(source).enumerated()), id: \.offset) { _, block in
                view(block)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func view(_ block: MarkdownBlock) -> some View {
        switch block {
        case let .heading(level, text):
            inline(text)
                .font(level == 1 ? .title2.bold() : level == 2 ? .title3.bold() : .headline)
                .padding(.top, 4)
        case let .paragraph(text):
            inline(text)
        case let .list(items):
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text(item.marker)
                            .foregroundStyle(.secondary)
                            .monospacedDigit()
                        inline(item.text)
                    }
                    .padding(.leading, CGFloat(item.depth) * 16)
                }
            }
        case let .quote(text):
            inline(text)
                .foregroundStyle(.secondary)
                .padding(.leading, 12)
                .overlay(alignment: .leading) {
                    Capsule().fill(.tint.opacity(0.6)).frame(width: 3)
                }
        case let .code(language, code):
            CodeBlock(language: language, code: code)
        case .rule:
            Divider()
        }
    }

    private func inline(_ text: String) -> Text {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        if var attributed = try? AttributedString(markdown: text, options: options) {
            for run in attributed.runs where run.inlinePresentationIntent?.contains(.code) == true {
                attributed[run.range].font = .body.monospaced()
                attributed[run.range].backgroundColor = Color.secondary.opacity(0.14)
            }
            return Text(attributed)
        }
        return Text(text)
    }
}

struct CodeBlock: View {
    let language: String
    let code: String
    @State private var copied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(language.isEmpty ? "code" : language)
                    .font(.caption2.weight(.medium))
                    .foregroundStyle(.secondary)
                Spacer()
                Button {
                    UIPasteboard.general.string = code
                    copied = true
                } label: {
                    Image(systemName: copied ? "checkmark" : "doc.on.doc")
                        .contentTransition(.symbolEffect(.replace))
                        .font(.caption)
                }
                .buttonStyle(.borderless)
                .sensoryFeedback(.success, trigger: copied)
            }
            .padding(.horizontal, 12)
            .padding(.top, 8)
            ScrollView(.horizontal, showsIndicators: false) {
                Text(code)
                    .font(.system(.footnote, design: .monospaced))
                    .textSelection(.enabled)
                    .padding(12)
            }
        }
        .background(Color(.secondarySystemBackground), in: .rect(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(.quaternary))
    }
}

enum MarkdownBlock: Equatable {
    case heading(Int, String)
    case paragraph(String)
    case list([ListItem])
    case quote(String)
    case code(String, String)
    case rule

    struct ListItem: Equatable {
        var marker: String
        var text: String
        var depth: Int
    }

    static func parse(_ source: String) -> [MarkdownBlock] {
        var blocks: [MarkdownBlock] = []
        var paragraph: [String] = []
        var items: [ListItem] = []
        var quote: [String] = []
        var fence: (language: String, lines: [String])?

        func flush() {
            if !paragraph.isEmpty {
                blocks.append(.paragraph(paragraph.joined(separator: "\n")))
            }
            if !items.isEmpty {
                blocks.append(.list(items))
            }
            if !quote.isEmpty {
                blocks.append(.quote(quote.joined(separator: "\n")))
            }
            paragraph = []
            items = []
            quote = []
        }

        for raw in source.components(separatedBy: "\n") {
            let line = raw.trimmingCharacters(in: .whitespaces)
            if var open = fence {
                if line.hasPrefix("```") {
                    blocks.append(.code(open.language, open.lines.joined(separator: "\n")))
                    fence = nil
                } else {
                    open.lines.append(raw)
                    fence = open
                }
                continue
            }
            if line.hasPrefix("```") {
                flush()
                fence = (String(line.dropFirst(3)).trimmingCharacters(in: .whitespaces), [])
                continue
            }
            if line.isEmpty {
                flush()
                continue
            }
            if line == "---" || line == "***" || line == "___" {
                flush()
                blocks.append(.rule)
                continue
            }
            if let hashes = line.prefix(while: { $0 == "#" }).count as Int?, (1 ... 6).contains(hashes),
               line.dropFirst(hashes).first == " "
            {
                flush()
                blocks.append(.heading(hashes, String(line.dropFirst(hashes + 1))))
                continue
            }
            if line.hasPrefix(">") {
                if !paragraph.isEmpty || !items.isEmpty {
                    flush()
                }
                quote.append(String(line.dropFirst()).trimmingCharacters(in: .whitespaces))
                continue
            }
            let indent = raw.prefix(while: { $0 == " " }).count / 2
            if line.hasPrefix("- ") || line.hasPrefix("* ") || line.hasPrefix("+ ") {
                if !paragraph.isEmpty {
                    flush()
                }
                items.append(ListItem(marker: "•", text: String(line.dropFirst(2)), depth: indent))
                continue
            }
            if let dot = line.firstIndex(of: "."), line[..<dot].allSatisfy(\.isNumber), !line[..<dot].isEmpty,
               line[line.index(after: dot)...].hasPrefix(" ")
            {
                if !paragraph.isEmpty {
                    flush()
                }
                items.append(ListItem(marker: String(line[...dot]), text: String(line[line.index(dot, offsetBy: 2)...]), depth: indent))
                continue
            }
            if !items.isEmpty, raw.hasPrefix("  ") {
                // a continuation line of the last list item.
                items[items.count - 1].text += " " + line
                continue
            }
            if !items.isEmpty || !quote.isEmpty {
                flush()
            }
            paragraph.append(raw)
        }
        if let open = fence {
            blocks.append(.code(open.language, open.lines.joined(separator: "\n")))
        }
        flush()
        return blocks
    }
}

extension String {
    /// The first letter in upper case, the rest as written: model names
    /// such as `gpt-6.2-sol` keep their case.
    var sentenceCased: String {
        prefix(1).uppercased() + dropFirst()
    }
}

/// Inline Markdown such as `code` and *emphasis*, as models write in
/// short text like questions; the text as written when it does not parse.
func inlineMarkdown(_ text: String) -> AttributedString {
    let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
    return (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text)
}
