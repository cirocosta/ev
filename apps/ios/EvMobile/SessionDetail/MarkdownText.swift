import EvKit
import SwiftUI

/// Renders the Markdown a model writes: headings, lists, quotes, fenced
/// code and tables as text, with inline styling from AttributedString.
struct MarkdownText: View {
    let source: String
    /// Text that grows with every token: only its last block is parsed
    /// again, and its passing states stay out of the shared caches.
    var streaming = false
    /// The parse of a streaming text, kept across tokens so that each one
    /// parses only what is not yet settled.
    @State private var growing = Growing()

    private final class Growing {
        var parser = GrowingMarkdown()
    }

    var body: some View {
        // blocks before `settled` no longer change: their styled text is
        // cached like a finished message's, and only the rest is restyled.
        let (blocks, settled) = streaming
            ? growing.parser.blocks(of: source) : (MarkdownBlock.cached(source), Int.max)
        VStack(alignment: .leading, spacing: 10) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { i, block in
                view(block, settled: i < settled)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// The blocks of a finished message as separate views, for a lazy stack
    /// to build one at a time. A long answer as a single row is laid out
    /// whole in the frame it scrolls into view, which a frame has no room
    /// for; block by block, the work per frame stays small however long
    /// the answer.
    func rows(spacing: CGFloat) -> some View {
        ForEach(Array(MarkdownBlock.cached(source).enumerated()), id: \.offset) { i, block in
            view(block, settled: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                // the stack spaces rows wider than blocks sit in an answer.
                .padding(.top, i == 0 ? 0 : 10 - spacing)
        }
    }

    @ViewBuilder
    private func view(_ block: MarkdownBlock, settled: Bool) -> some View {
        switch block {
        case let .heading(level, text):
            prose(text, settled: settled)
                .font(level == 1 ? .title2.bold() : level == 2 ? .title3.bold() : .headline)
                .padding(.top, 4)
        case let .paragraph(text):
            prose(text, settled: settled)
        case let .list(items):
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text(item.marker)
                            .foregroundStyle(.secondary)
                            .monospacedDigit()
                        prose(item.text, settled: settled)
                    }
                    .padding(.leading, CGFloat(item.depth) * 16)
                }
            }
        case let .quote(text):
            prose(text, settled: settled)
                .foregroundStyle(.secondary)
                .padding(.leading, 12)
                .overlay(alignment: .leading) {
                    Capsule().fill(.secondary).frame(width: 3)
                }
        case let .code(language, code):
            CodeBlock(language: language, code: code)
        case .rule:
            Divider()
        }
    }

    /// Prose, its new words easing in while it streams.
    @ViewBuilder
    private func prose(_ text: String, settled: Bool) -> some View {
        if streaming {
            RevealText(text: Text(Inline.styled(text, cache: settled)), key: text)
        } else {
            Text(Inline.styled(text, cache: true))
        }
    }
}

extension MarkdownText {
    /// Parses and styles messages ahead of their rows, off the main actor:
    /// newest first, as a person scrolls back from the end. A row that is
    /// built later finds its text ready, so scrolling parses nothing.
    nonisolated static func prepare(_ sources: [String]) async {
        for source in sources {
            if Task.isCancelled {
                return
            }
            for block in MarkdownBlock.cached(source) {
                switch block {
                case let .heading(_, text), let .paragraph(text), let .quote(text):
                    _ = Inline.styled(text, cache: true)
                case let .list(items):
                    for item in items {
                        _ = Inline.styled(item.text, cache: true)
                    }
                case .code, .rule:
                    break
                }
            }
            await Task.yield()
        }
    }
}

/// Inline Markdown, styled once per text: parsing it is slow, and lazy
/// rows parse again each time they scroll back into view.
private enum Inline {
    private final class Box {
        let value: AttributedString
        init(_ value: AttributedString) {
            self.value = value
        }
    }

    /// NSCache is thread-safe and evicts under memory pressure.
    private nonisolated(unsafe) static let cache: NSCache<NSString, Box> = {
        let cache = NSCache<NSString, Box>()
        cache.totalCostLimit = 4 << 20
        return cache
    }()

    /// `cache` is off for text still streaming, whose passing states
    /// would push finished messages out.
    static func styled(_ text: String, cache useCache: Bool) -> AttributedString {
        if useCache, let hit = cache.object(forKey: text as NSString) {
            return hit.value
        }
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        guard var attributed = try? AttributedString(markdown: text, options: options) else {
            return AttributedString(text)
        }
        for run in attributed.runs where run.inlinePresentationIntent?.contains(.code) == true {
            // a step smaller than the prose, so code sits in the line
            // instead of shouting over it.
            attributed[run.range].font = .callout.monospaced()
            attributed[run.range].backgroundColor = Color.secondary.opacity(0.08)
        }
        if useCache {
            cache.setObject(Box(attributed), forKey: text as NSString, cost: text.utf8.count)
        }
        return attributed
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
                        .hitTarget()
                }
                .buttonStyle(.borderless)
                .tint(.secondary)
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
/// Parsed once per text: question cards are rebuilt as they scroll.
func inlineMarkdown(_ text: String) -> AttributedString {
    if let hit = PlainInline.cache.object(forKey: text as NSString) {
        return hit.value
    }
    let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
    let parsed = (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text)
    PlainInline.cache.setObject(PlainInline.Box(parsed), forKey: text as NSString, cost: text.utf8.count)
    return parsed
}

private enum PlainInline {
    final class Box {
        let value: AttributedString
        init(_ value: AttributedString) {
            self.value = value
        }
    }

    /// NSCache is thread-safe and evicts under memory pressure.
    nonisolated(unsafe) static let cache: NSCache<NSString, Box> = {
        let cache = NSCache<NSString, Box>()
        cache.totalCostLimit = 1 << 20
        return cache
    }()
}

extension View {
    /// Grows what a tap reaches to 44 points without growing the layout:
    /// the feed keeps its tight rhythm and small controls stay reachable.
    /// It goes on a button's label, which is what the button hit-tests.
    func hitTarget(_ alignment: Alignment = .center) -> some View {
        background(alignment: alignment) {
            Color.clear
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(.rect)
        }
    }
}
