import EvKit
import SwiftUI

/// Renders the Markdown a model writes: headings, lists, quotes, fenced
/// code and tables as text, with inline styling from AttributedString.
struct MarkdownText: View {
    let source: String
    /// Text that grows with every token: only its last block is parsed
    /// again, and its passing states stay out of the shared caches.
    var streaming = false
    /// Numbers a streaming text that only grows (see `GrowingMarkdown`).
    var stream: Int?
    var selectable = false
    var gitHub: GitHubMarkdown?
    var workspace: WorkspaceRow?
    var comment: ((String) -> Void)?
    /// The parse of a streaming text, kept across tokens so that each one
    /// parses only what is not yet settled.
    @State private var growing = Growing()

    private final class Growing {
        /// A code block shows no more than its head while it streams.
        var parser = GrowingMarkdown(shown: CodeBlock.inlineBytes)
    }

    var body: some View {
        if let gitHub {
            VStack(alignment: .leading, spacing: Space.block) {
                ForEach(GitHubMarkdownRow.rows(source)) { row in
                    Self.row(row.block, gitHub: gitHub)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            markdown
        }
    }

    private var markdown: some View {
        // blocks before `settled` no longer change: their styled text is
        // cached like a finished message's, and only the rest is restyled.
        let (blocks, settled) = streaming
            ? growing.parser.blocks(of: source, stream: stream) : (MarkdownBlock.cached(source), Int.max)
        return VStack(alignment: .leading, spacing: Space.block) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { i, block in
                view(block, settled: i < settled)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// One block of a finished message as a view of its own, for a lazy
    /// stack to build one at a time. A long answer as a single row is laid
    /// out whole in the frame it scrolls into view, which a frame has no
    /// room for; block by block, the work per frame stays small however
    /// long the answer.
    static func row(
        _ block: MarkdownBlock, selectable: Bool = false, gitHub: GitHubMarkdown? = nil,
        workspace: WorkspaceRow? = nil, comment: ((String) -> Void)? = nil
    ) -> some View {
        MarkdownText(source: "", selectable: selectable, gitHub: gitHub, workspace: workspace, comment: comment).view(
            block,
            settled: true
        )
    }

    @ViewBuilder
    static func row(_ block: GitHubMarkdownBlock, gitHub: GitHubMarkdown) -> some View {
        switch block {
        case let .markdown(block):
            row(block, gitHub: gitHub)
        case let .disclosure(summary, source, initiallyExpanded):
            GitHubDisclosureRow(summary: summary, source: source, initiallyExpanded: initiallyExpanded, gitHub: gitHub)
        }
    }

    @ViewBuilder
    private func view(_ block: MarkdownBlock, settled: Bool) -> some View {
        switch block {
        case let .heading(level, text):
            prose(text, settled: settled, style: .heading(level))
                .font(level == 1 ? .title2.bold() : level == 2 ? .title3.bold() : .headline)
                .padding(.top, 4)
                .accessibilityAddTraits(.isHeader)
        case let .paragraph(text):
            prose(text, settled: settled)
        case let .list(items):
            VStack(alignment: .leading, spacing: Space.item) {
                ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                    HStack(alignment: selectable ? .top : .firstTextBaseline, spacing: 8) {
                        if gitHub != nil, let task = GitHubMarkdown.task(item.text) {
                            Image(systemName: task.checked ? "checkmark.square.fill" : "square")
                                .font(.subheadline)
                                .foregroundStyle(task.checked ? Theme.running : Theme.inkDim)
                                .accessibilityLabel(task.checked ? "Checked" : "Unchecked")
                            prose(task.label, settled: settled)
                        } else {
                            Text(item.marker)
                                .foregroundStyle(Theme.inkDim)
                                .monospacedDigit()
                            prose(item.text, settled: settled)
                        }
                    }
                    .padding(.leading, CGFloat(item.depth) * 16)
                }
            }
        case let .quote(text):
            prose(text, settled: settled, style: .quote)
                .foregroundStyle(Theme.inkDim)
                .padding(.leading, 12)
                .overlay(alignment: .leading) {
                    Capsule().fill(Theme.faint).frame(width: 3)
                }
        case let .visual(language, code, _) where gitHub != nil && language == "mermaid":
            if let client = gitHub?.previews, code.utf8.count <= 16 << 10 {
                VisualPreviewRow(client: client, origin: .mermaid(Data(code.utf8)), language: "Mermaid", source: code)
            } else {
                MermaidSourceRow(source: code)
            }
        case let .code(language, code), let .visual(language, code, _):
            CodeBlock(language: language, code: code)
        case .rule:
            Divider()
        case let .table(header, rows, first, plan):
            TableBlock(header: header, rows: rows, first: first, plan: plan, gitHub: gitHub)
        }
    }

    /// Inline Markdown as styled text, as a paragraph of an answer shows.
    nonisolated static func styled(_ text: String, gitHub: GitHubMarkdown? = nil) -> AttributedString {
        Inline.styled(text, cache: true, gitHub: gitHub)
    }

    static func imageLinks(_ attributed: AttributedString) -> AttributedString {
        var output = AttributedString()
        for run in attributed.runs {
            var part = AttributedString(attributed[run.range])
            if let url = run.imageURL {
                part.imageURL = nil
                if GitHubMarkdown.isWebURL(url) {
                    let alt = String(part.characters).replacingOccurrences(of: "\u{FFFC}", with: "")
                    part = AttributedString(alt.isEmpty ? "Open image on GitHub" : alt)
                    part.link = url
                    part.underlineStyle = .single
                }
            }
            output += part
        }
        return output
    }

    /// Prose, its new words easing in while it streams.
    @ViewBuilder
    private func prose(_ text: String, settled: Bool, style: PlanSelectableText.Style = .body) -> some View {
        if streaming {
            RevealText(text: Text(Inline.styled(text, cache: settled)), key: text)
        } else if selectable {
            PlanSelectableText(text: text, style: style, comment: comment)
                .accessibilityActions {
                    if let comment {
                        Button("Comment on Passage") { comment(String(Self.styled(text).characters)) }
                    }
                }
        } else {
            let attributed = Self.styled(text, gitHub: gitHub)
            if let workspace, text.utf8.contains(33) {
                workspace.prose(attributed)
            } else if gitHub == nil {
                Text(attributed)
            } else {
                GitHubPhotoProse(text: attributed).lineSpacing(Space.hair)
            }
        }
    }
}

extension MarkdownText {
    /// Parses and styles messages ahead of their rows, off the main actor:
    /// newest first, as a person scrolls back from the end. A row that is
    /// built later finds its text ready, so scrolling parses nothing.
    @concurrent
    nonisolated static func prepareImageSelectors(_ sources: [String], gitHub: GitHubMarkdown) async -> [String] {
        guard sources.reduce(0, { $0 + $1.utf8.count }) <= 512 << 10 else { return [] }
        await prepare(sources, gitHub: gitHub)
        guard !Task.isCancelled else { return [] }
        let prose = sources.flatMap { GitHubImagePart.visibleProse(in: GitHubMarkdownBlock.cached($0)) }
        return GitHubImagePart.selectors(in: prose.flatMap { GitHubImagePart.split(styled($0, gitHub: gitHub)) })
    }

    @concurrent
    nonisolated static func prepare(_ sources: [String], gitHub: GitHubMarkdown? = nil) async {
        for source in sources {
            if Task.isCancelled {
                return
            }
            let blocks = gitHub == nil ? MarkdownBlock.cached(source) : GitHubMarkdownBlock.cached(source).compactMap {
                if case let .markdown(block) = $0 {
                    return block
                }
                return nil
            }
            for block in blocks {
                if Task.isCancelled {
                    return
                }
                switch block {
                case let .heading(_, text), let .paragraph(text), let .quote(text):
                    _ = styled(text, gitHub: gitHub)
                case let .list(items):
                    for item in items {
                        let task = gitHub.flatMap { _ in GitHubMarkdown.task(item.text) }
                        _ = styled(task?.label ?? item.text, gitHub: gitHub)
                    }
                case let .table(header, rows, _, _):
                    for cell in header + rows.flatMap(\.self) {
                        _ = gitHub == nil ? inlineMarkdown(cell) : styled(cell, gitHub: gitHub)
                    }
                case .code, .visual, .rule:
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

    private nonisolated(unsafe) static let discussionCache: NSCache<NSString, Box> = {
        let cache = NSCache<NSString, Box>()
        cache.totalCostLimit = 4 << 20
        cache.countLimit = 2048
        return cache
    }()

    /// `cache` is off for text still streaming, whose passing states
    /// would push finished messages out.
    static func styled(_ text: String, cache useCache: Bool, gitHub: GitHubMarkdown? = nil) -> AttributedString {
        let store = gitHub == nil ? cache : discussionCache
        let key = (gitHub.map { ($0.page?.absoluteString ?? "") + "\0" + text } ?? text) as NSString
        if useCache, let hit = store.object(forKey: key) {
            return hit.value
        }
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        guard var attributed = try? AttributedString(markdown: text, options: options, baseURL: gitHub?.page) else {
            return AttributedString(text)
        }
        for run in attributed.runs where run.inlinePresentationIntent?.contains(.code) == true {
            // a step smaller than the prose, so code sits in the line
            // instead of shouting over it.
            attributed[run.range].font = .callout.monospaced()
            attributed[run.range].backgroundColor = Theme.fill
        }
        if let gitHub {
            attributed = GitHubImageAsset.recognizingHTML(in: attributed)
            gitHub.addReferences(to: &attributed)
            for run in attributed.runs {
                guard let url = run.link else { continue }
                if GitHubMarkdown.isWebURL(url) {
                    attributed[run.range].underlineStyle = .single
                } else {
                    attributed[run.range].link = nil
                }
            }
        }
        if useCache {
            let cost = gitHub == nil ? text.utf8.count : key.length * 2 + text.utf8.count
            store.setObject(Box(attributed), forKey: key, cost: cost)
        }
        return attributed
    }
}

struct CodeBlock: View {
    let language: String
    let code: String
    var compact = false
    @State private var showingAll = false

    /// Lines of code shown in the feed; a longer block shows these and
    /// opens whole in a sheet, so no row of the feed is screens tall.
    nonisolated static let inlineLines = 30
    /// And as much text at most, about those lines at a full width: one
    /// line of any length is otherwise drawn whole.
    nonisolated static let inlineBytes = 4096

    /// The first lines of `code`; nil when it is short enough to show
    /// whole. It reads no more of the code than it shows, so how many
    /// lines there are in all is not known, and not said.
    nonisolated static func head(of code: String) -> String? {
        Excerpt.head(of: code, lines: inlineLines, bytes: inlineBytes)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(language.isEmpty ? "code" : language)
                    .font(.eyebrow)
                    .foregroundStyle(Theme.inkDim)
                Spacer()
                CopyButton(title: "Copy code", text: code)
            }
            .padding(.horizontal, 12)
            .padding(.top, 8)
            let head = compact ? nil : Self.head(of: code)
            ScrollView(.horizontal, showsIndicators: false) {
                Text(verbatim: compact ? String(code.prefix(1024)) : head ?? code)
                    .lineLimit(compact ? 4 : nil)
                    .font(.system(.footnote, design: .monospaced))
                    .textSelection(.enabled)
                    .padding(12)
            }
            if head != nil {
                Divider()
                ShowAllButton { showingAll = true }
                    .padding(.horizontal, Space.block)
                    .padding(.vertical, Space.close)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .sheet(isPresented: $showingAll) {
            FullText(title: language.isEmpty ? "Code" : language, text: code)
        }
        .background(Theme.fill, in: .rect(cornerRadius: Radius.card))
        .overlay(RoundedRectangle(cornerRadius: Radius.card).strokeBorder(Theme.border))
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
