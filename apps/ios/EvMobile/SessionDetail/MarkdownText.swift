import EvKit
import SwiftUI

/// Renders the Markdown a model writes: headings, lists, quotes, fenced
/// code and tables as text, with inline styling from AttributedString.
struct MarkdownText: View {
    let source: String
    /// Text that grows with every token: parsed directly, so its passing
    /// prefixes do not crowd finished messages out of the shared cache.
    var streaming = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(
                Array((streaming ? MarkdownBlock.parse(source) : MarkdownBlock.cached(source)).enumerated()),
                id: \.offset
            ) { _, block in
                view(block)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func view(_ block: MarkdownBlock) -> some View {
        switch block {
        case let .heading(level, text):
            prose(text)
                .font(level == 1 ? .title2.bold() : level == 2 ? .title3.bold() : .headline)
                .padding(.top, 4)
        case let .paragraph(text):
            prose(text)
        case let .list(items):
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text(item.marker)
                            .foregroundStyle(.secondary)
                            .monospacedDigit()
                        prose(item.text)
                    }
                    .padding(.leading, CGFloat(item.depth) * 16)
                }
            }
        case let .quote(text):
            prose(text)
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

    /// Prose, its new words easing in while it streams.
    @ViewBuilder
    private func prose(_ text: String) -> some View {
        if streaming {
            RevealText(text: inline(text), key: text)
        } else {
            inline(text)
        }
    }

    private func inline(_ text: String) -> Text {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        if var attributed = try? AttributedString(markdown: text, options: options) {
            for run in attributed.runs where run.inlinePresentationIntent?.contains(.code) == true {
                // a step smaller than the prose, so code sits in the line
                // instead of shouting over it.
                attributed[run.range].font = .callout.monospaced()
                attributed[run.range].backgroundColor = Color.secondary.opacity(0.08)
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
        .background(Theme.fill, in: .rect(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(.quaternary))
    }
}

/// Inline Markdown such as `code` and *emphasis*, as models write in
/// short text like questions; the text as written when it does not parse.
func inlineMarkdown(_ text: String) -> AttributedString {
    let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
    return (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text)
}
