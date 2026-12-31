import AssistantKit
import EvKit
import SwiftUI

extension View {
    func bubble(mine: Bool, first: Bool = true, last: Bool = true) -> some View {
        font(.system(size: 15))
            .lineSpacing(3)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: first && last ? nil : .infinity, alignment: .leading)
            .padding(.horizontal, 17)
            .padding(.top, first ? 12 : 5)
            .padding(.bottom, last ? 12 : 5)
            .background(
                mine ? Color.accentColor.opacity(0.12) : Color.primary.opacity(0.052),
                in: .rect(
                    topLeadingRadius: first ? 21 : 0,
                    bottomLeadingRadius: last ? 21 : 0,
                    bottomTrailingRadius: last ? 21 : 0,
                    topTrailingRadius: first ? 21 : 0,
                ),
            )
            // continue the same bubble across the stack's inter-row gap.
            .padding(.top, first ? 0 : -5)
            .padding(.bottom, last ? 0 : -5)
            .padding(mine ? .leading : .trailing, 38)
            .frame(maxWidth: .infinity, alignment: mine ? .trailing : .leading)
            .speaker(mine ? "You" : "Assistant", first: first)
    }

    func reply(first: Bool, last: Bool, workspace: Workspace?, key: WorkspaceKey) -> some View {
        bubble(mine: false, first: first, last: last)
            .environment(\.openURL, OpenURLAction { url in
                switch url.scheme?.lowercased() {
                case "https", "http": .systemAction
                default: workspace?.open(url, for: key) == true ? .handled : .discarded
                }
            })
    }

    @ViewBuilder private func speaker(_ name: LocalizedStringKey, first: Bool) -> some View {
        if first {
            accessibilityElement(children: .contain).accessibilityLabel(name)
        } else {
            self
        }
    }
}

struct Bubble: View {
    let row: ChatRow
    let daemon: Daemon
    let key: WorkspaceKey
    var workspace: Workspace?
    let review: (AsyncQuestionItem) -> Void

    var body: some View {
        switch row.item.kind {
        case let .assistant(text):
            Group {
                if let block = row.block {
                    Prose(block: block)
                } else {
                    Text(text)
                }
            }
            .reply(first: row.first, last: row.last, workspace: workspace, key: key)
            .contextMenu { CopyText(text: text) }
        case let .user(line):
            VStack(alignment: .trailing, spacing: 8) {
                ForEach(line.input.attachments.indices, id: \.self) { i in
                    let attachment = line.input.attachments[i]
                    Photo(attachment: attachment, target: key.target, daemon: daemon)
                        .id(attachment.ref)
                }
                if line.input.from == "voice", !line.input.text.isEmpty {
                    SpokenBubble(text: line.input.text, mine: true)
                } else if !line.input.text.isEmpty {
                    userText(line.input.text)
                        .bubble(mine: true)
                        .environment(\.openURL, OpenURLAction { url in
                            workspace?.open(url, for: key) == true ? .handled : .discarded
                        })
                        .contextMenu { CopyText(text: line.input.text) }
                }
                switch line.state {
                case .queued: Text("Queued").font(.caption).foregroundStyle(.secondary)
                case .delivered: EmptyView()
                case let .discarded(reason): Text(reason).font(.callout).foregroundStyle(.red)
                }
            }
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .trailing)
        case let .turnEnd(summary):
            if summary.editedFiles > 0 {
                let count = summary.editedFiles
                Button {
                    workspace?.review(key)
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "arrow.triangle.branch")
                        Text(count == 1 ? "1 file edited" : "\(count) files edited")
                        Text("· Review Changes")
                        Image(systemName: "chevron.right").font(.caption2)
                    }
                    .font(.callout.weight(.medium)).foregroundStyle(.secondary)
                    .padding(.leading, 7).frame(minHeight: 22).contentShape(Rectangle())
                }
                .buttonStyle(.plain).help("Review all recorded edits in this chapter")
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            if summary.end.status != "done" {
                Label(
                    summary.end.error.isEmpty ? summary.end.status.capitalized : summary.end.error,
                    systemImage: summary.end.status == "error" ? "exclamationmark.circle" : "stop.circle",
                )
                .foregroundStyle(.secondary).textSelection(.enabled)
            }
        case let .question(card):
            Questions(questions: card.question.questions, replies: card.answer?.answers)
        case let .asyncQuestion(card):
            Questions(questions: card.post.questions, replies: card.answers)
            switch card.status {
            case .open, .deliveryInterrupted:
                Button(card.status == .open ? "Review Question" : "Review Interrupted Answer") { review(card) }
                    .buttonStyle(.link).frame(maxWidth: .infinity, alignment: .leading)
            case .replyQueued: Text("Answer queued").font(.callout).foregroundStyle(.secondary)
            case .closed: Text("Question closed").font(.callout).foregroundStyle(.secondary)
            case .journaled:
                if card.deliveryUncertain {
                    Text("Answer recorded. The turn ended before delivery could be confirmed.")
                        .font(.callout).foregroundStyle(.secondary)
                }
            }
        case let .spoken(line): SpokenBubble(text: line.text, mine: line.mine)
        case let .notice(text), let .milestone(text):
            Text(text).font(.callout).foregroundStyle(.secondary).textSelection(.enabled)
        case .tool, .thinking: EmptyView()
        }
    }

    private func userText(_ text: String) -> Text {
        guard text.utf8.count <= 32 * 1024, text.contains(":") || text.contains("#") else {
            return Text(verbatim: text)
        }
        return Text(SourceLinks.userMessage(text))
    }
}

/// A partial, its final caption and its saved row share the same metrics.
struct SpokenBubble: View {
    let text: String
    let mine: Bool

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: "waveform")
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(.secondary)
                .accessibilityLabel("Voice")
            Text(text)
        }
        .bubble(mine: mine)
        .contextMenu { CopyText(text: text) }
    }
}

private struct Photo: View {
    let attachment: Attachment
    let target: Target
    let daemon: Daemon
    @State private var image: CGImage?
    @State private var failed = false

    private var name: String {
        let filename = attachment.name.split(
            omittingEmptySubsequences: false,
            whereSeparator: { $0 == "/" || $0 == "\\" },
        ).last
        let label = filename?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return label.isEmpty ? "Image" : label
    }

    private var status: String {
        if failed {
            return "Preview unavailable"
        }
        return image == nil ? "Loading preview" : "Preview loaded"
    }

    /// AppKit measures the row before the thumbnail arrives. Keep the
    /// image out of layout, including on a failed or delayed download.
    private var aspect: CGFloat {
        guard attachment.width > 0, attachment.height > 0 else { return 1.5 }
        return min(6, max(0.5, CGFloat(attachment.width) / CGFloat(attachment.height)))
    }

    var body: some View {
        VStack(alignment: .trailing, spacing: 4) {
            Rectangle()
                .fill(.quinary)
                .aspectRatio(aspect, contentMode: .fit)
                .frame(maxWidth: min(300, 216 * aspect))
                .overlay {
                    if let image {
                        Image(decorative: image, scale: 2)
                            .resizable().scaledToFit()
                    } else {
                        Image(systemName: failed ? "exclamationmark.triangle" : "photo")
                            .foregroundStyle(.secondary)
                    }
                }
                .clipShape(.rect(cornerRadius: 12))
                .overlay { RoundedRectangle(cornerRadius: 12).strokeBorder(.quaternary) }
            Text(failed ? status : name)
                .font(.caption).foregroundStyle(.secondary)
                .truncationMode(.middle).lineLimit(1)
                .frame(maxWidth: min(300, 216 * aspect), alignment: .trailing)
        }
        .help(name)
        .accessibilityRepresentation { Text("You, \(name), \(status)") }
        .task {
            guard image == nil else { return }
            failed = false
            do {
                image = try await daemon.thumbnail(attachment, in: target)
            } catch { failed = !Task.isCancelled }
        }
    }
}

struct CopyText: View {
    let text: String
    var body: some View {
        Button("Copy", systemImage: "doc.on.doc") {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
        }
    }
}

struct Questions: View {
    let questions: [Query]
    let replies: [Reply]?

    var body: some View {
        // Keep the option indexes local to this card. In the lazy feed
        // every card otherwise contributes a row with index zero.
        VStack(spacing: 10) { contents }
    }

    @ViewBuilder private var contents: some View {
        ForEach(questions.indices, id: \.self) { i in
            let query = questions[i]
            Text(query.question).bubble(mine: false)
            if let replies, replies.indices.contains(i) {
                let reply = replies[i]
                let options = reply.options.compactMap { index in
                    query.options.indices.contains(index) ? query.options[index].title : nil
                }
                let response = (options + [reply.text]).filter { !$0.isEmpty }.joined(separator: ", ")
                if response.isEmpty {
                    Text("Skipped").foregroundStyle(.secondary).frame(maxWidth: .infinity, alignment: .trailing)
                } else {
                    Text(response).bubble(mine: true)
                }
            }
        }
        if replies?.isEmpty == true {
            Text("Declined").foregroundStyle(.secondary)
        }
    }
}

struct Prose: View {
    @Environment(\.layoutDirection) private var layoutDirection
    let block: MarkdownBlock
    var streaming = false

    var body: some View {
        switch block {
        case let .heading(level, text):
            inline(text, heading: AccessibilityHeadingLevel(rawValue: UInt(clamping: level)))
                .font(.system(size: level == 1 ? 19 : 16, weight: .semibold))
        case let .paragraph(text):
            inline(text)
        case let .quote(text):
            inline(text).italic().foregroundStyle(.secondary)
                .padding(.leading, 12).overlay(alignment: .leading) {
                    Capsule().fill(.tertiary).frame(width: 3)
                }
        case .rule: Divider()
        case let .list(items):
            if !streaming, layoutDirection == .leftToRight, items.count >= 64 {
                ListPairs(indents: items.map { CGFloat(min(6, $0.depth)) * 13 }) {
                    ForEach(items.indices, id: \.self) { i in
                        Text(items[i].marker)
                        inline(items[i].text)
                    }
                }
            } else {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(items.indices, id: \.self) { i in
                        HStack(alignment: .firstTextBaseline, spacing: 7) {
                            Text(items[i].marker)
                            inline(items[i].text)
                        }.padding(.leading, CGFloat(min(6, items[i].depth)) * 13)
                    }
                }
            }
        case let .code(language, text), let .visual(language, text, _):
            VStack(alignment: .leading, spacing: 5) {
                HStack {
                    Text(language).font(.caption).foregroundStyle(.secondary)
                    Spacer()
                    CopyText(text: text).labelStyle(.iconOnly).buttonStyle(.plain)
                }
                ScrollView(.horizontal) {
                    Text(text).font(.system(size: 13, design: .monospaced)).fixedSize()
                }
            }
            .padding(11).background(.background.opacity(0.7), in: .rect(cornerRadius: 10))
        case let .table(header, rows, _, _):
            ScrollView(.horizontal) {
                Grid(alignment: .topLeading, horizontalSpacing: 14, verticalSpacing: 7) {
                    GridRow {
                        ForEach(header.indices, id: \.self) { i in inline(header[i]).bold() }
                    }
                    Divider()
                    ForEach(rows.indices, id: \.self) { r in
                        GridRow {
                            ForEach(header.indices, id: \.self) { c in
                                inline(rows[r].indices.contains(c) ? rows[r][c] : "")
                            }
                        }
                    }
                }
                .font(.callout)
            }
        }
    }

    /// Resolve links before the first measurement. Replacing a long URL
    /// with its label later can move the reader by several lines.
    @ViewBuilder private func inline(_ source: String, heading: AccessibilityHeadingLevel? = nil) -> some View {
        let text = styled(source)
        if let heading {
            // On macOS the selectable text keeps its own links.
            // The container can carry both the speaker and the heading.
            text
                .accessibilityElement(children: .contain)
                .accessibilityValue(text)
                .accessibilityHeading(heading)
        } else {
            text
        }
    }

    private final class Parsed {
        let text: AttributedString
        init(_ text: AttributedString) {
            self.text = text
        }
    }

    private static let cache: NSCache<NSString, Parsed> = {
        let cache = NSCache<NSString, Parsed>()
        cache.totalCostLimit = 4 << 20
        cache.countLimit = 2048
        return cache
    }()

    private func styled(_ source: String) -> Text {
        // Bound the work per inline run on the main thread. A pasted log
        // can be many megabytes even when it is one paragraph.
        guard source.utf8.count <= 32 * 1024 else { return Text(source) }
        let key = source as NSString
        if let hit = Self.cache.object(forKey: key) {
            return Text(hit.text)
        }
        let options = AttributedString.MarkdownParsingOptions(
            interpretedSyntax: .inlineOnlyPreservingWhitespace,
            failurePolicy: .returnPartiallyParsedIfPossible,
        )
        let parsed = (try? AttributedString(markdown: source, options: options)) ?? AttributedString(source)
        let text = SourceLinks.adding(to: parsed)
        // Don't let every prefix of a streaming reply evict saved messages.
        if !streaming {
            Self.cache.setObject(Parsed(text), forKey: key, cost: source.utf8.count)
        }
        return Text(text)
    }
}

/// Fast baseline-aligned placement when a marker can keep its ideal
/// width, otherwise defer its row to SwiftUI's exact native HStack.
private struct ListPairs: Layout {
    var indents: [CGFloat]
    private var pairLayout: HStackLayout {
        HStackLayout(alignment: .firstTextBaseline, spacing: 7)
    }

    private var fallbackLayout: VStackLayout {
        VStackLayout(alignment: .leading, spacing: 6)
    }

    enum Entry {
        case measured(marker: CGPoint, body: CGPoint, proposal: ProposedViewSize)
        case native(frame: CGRect, proposal: ProposedViewSize)
    }

    struct Cache {
        var rows: [HStackLayout.Cache?]
        var fallback: VStackLayout.Cache?
        var entries: [Entry] = []
        var width: CGFloat?
        var size: CGSize = .zero
        var valid = false
    }

    func makeCache(subviews _: Subviews) -> Cache {
        Cache(rows: Array(repeating: nil, count: indents.count))
    }

    func updateCache(_ cache: inout Cache, subviews: Subviews) {
        cache = makeCache(subviews: subviews)
    }

    private func measure(_ width: CGFloat?, subviews: Subviews, cache: inout Cache) {
        if cache.rows.count != indents.count {
            cache = makeCache(subviews: subviews)
        }
        if cache.valid, cache.width == width {
            return
        }
        let layout = pairLayout
        cache.width = width
        cache.entries.removeAll(keepingCapacity: true)
        cache.entries.reserveCapacity(indents.count)
        var y: CGFloat = 0
        var widest: CGFloat = 0
        for i in indents.indices {
            let indent = indents[i]
            let marker = subviews[i * 2].dimensions(in: .unspecified)
            let available = width.map { max(0, $0 - indent) }
            // Only these two plain Text children (without individual
            // layout priorities, frames or line limits) use the fast path.
            // Let HStackLayout handle the compression boundary itself.
            if let available, marker.width >= (available - 7) / 2 {
                let pair = subviews[(i * 2) ..< (i * 2 + 2)]
                if cache.rows[i] == nil {
                    cache.rows[i] = nativeCache(layout, subviews: pair)
                }
                let proposal = ProposedViewSize(width: available, height: nil)
                let size = nativeSize(layout, proposal: proposal, subviews: pair, cache: &cache.rows[i]!)
                cache.entries.append(.native(
                    frame: CGRect(origin: CGPoint(x: indent, y: y), size: size),
                    proposal: proposal,
                ))
                widest = max(widest, indent + size.width)
                y += size.height + 6
            } else {
                let proposal = ProposedViewSize(width: available.map { max(0, $0 - marker.width - 7) }, height: nil)
                let body = subviews[i * 2 + 1].dimensions(in: proposal)
                let ma = marker[.firstTextBaseline]
                let ba = body[.firstTextBaseline]
                let ascent = max(ma, ba)
                let descent = max(marker.height - ma, body.height - ba)
                cache.entries.append(.measured(
                    marker: CGPoint(x: indent, y: y + ascent - ma),
                    body: CGPoint(x: indent + marker.width + 7, y: y + ascent - ba),
                    proposal: proposal,
                ))
                widest = max(widest, indent + marker.width + 7 + body.width)
                y += ascent + descent + 6
            }
        }
        cache.size = CGSize(width: widest, height: max(0, y - 6))
        cache.valid = true
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout Cache) -> CGSize {
        guard subviews.count == indents.count * 2 else {
            let layout = fallbackLayout
            if cache.fallback == nil {
                cache.fallback = nativeCache(layout, subviews: subviews)
            }
            return nativeSize(layout, proposal: proposal, subviews: subviews, cache: &cache.fallback!)
        }
        measure(proposal.width, subviews: subviews, cache: &cache)
        return cache.size
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout Cache) {
        guard subviews.count == indents.count * 2 else {
            let layout = fallbackLayout
            if cache.fallback == nil {
                cache.fallback = nativeCache(layout, subviews: subviews)
            }
            nativePlace(layout, in: bounds, proposal: proposal, subviews: subviews, cache: &cache.fallback!)
            return
        }
        measure(proposal.width, subviews: subviews, cache: &cache)
        let layout = pairLayout
        for i in cache.entries.indices {
            switch cache.entries[i] {
            case let .measured(marker, body, proposal):
                subviews[i * 2].place(
                    at: CGPoint(x: bounds.minX + marker.x, y: bounds.minY + marker.y),
                    anchor: .topLeading,
                    proposal: .unspecified,
                )
                subviews[i * 2 + 1].place(
                    at: CGPoint(x: bounds.minX + body.x, y: bounds.minY + body.y),
                    anchor: .topLeading,
                    proposal: proposal,
                )
            case let .native(frame, proposal):
                nativePlace(
                    layout,
                    in: frame.offsetBy(dx: bounds.minX, dy: bounds.minY),
                    proposal: proposal,
                    subviews: subviews[(i * 2) ..< (i * 2 + 2)],
                    cache: &cache.rows[i]!,
                )
            }
        }
    }
}

/// Invoke the public Layout requirements generically: the concrete system
/// layout types do not expose these witness methods as members.
private func nativeCache<L: Layout>(_ layout: L, subviews: LayoutSubviews) -> L.Cache {
    layout.makeCache(subviews: subviews)
}

private func nativeSize<L: Layout>(
    _ layout: L,
    proposal: ProposedViewSize,
    subviews: LayoutSubviews,
    cache: inout L.Cache,
) -> CGSize {
    layout.sizeThatFits(proposal: proposal, subviews: subviews, cache: &cache)
}

private func nativePlace<L: Layout>(
    _ layout: L,
    in bounds: CGRect,
    proposal: ProposedViewSize,
    subviews: LayoutSubviews,
    cache: inout L.Cache,
) {
    layout.placeSubviews(in: bounds, proposal: proposal, subviews: subviews, cache: &cache)
}
