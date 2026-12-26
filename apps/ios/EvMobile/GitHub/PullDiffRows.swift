import EvKit
import SwiftUI

/// A file's lines, or why there are none to show.
struct DiffFileBody: View {
    let file: GitHub.PullFile
    let rows: [Diff.Row]?
    /// The file's threads by place, indexed once per discussion read.
    let threads: [PullChangesModel.Place: [PullChangesModel.ThreadPreview]]
    /// Starts a comment on a line; nil where none can be written.
    var comment: ((Diff.Row) -> Void)?
    var reply: ((Int) -> Void)?
    var resolution: ((PullChangesModel.ThreadPreview) -> ThreadResolutionControl?)?
    var gitHub: GitHubMarkdown?
    /// The id of the row chosen in this file, if one is.
    var chosen: Int?
    /// Chooses a line by tap; nil while lines are not being chosen.
    var choose: ((Diff.Row) -> Void)?

    var body: some View {
        if file.patch == nil {
            Text(file
                .patchState == "too_large" ? "This file's diff is too large to show." :
                "No diff to show for this file.")
                .font(.footnote)
                .foregroundStyle(Theme.inkDim)
                .padding(.horizontal, Space.block + 4)
                .padding(.vertical, Space.block)
        } else if let rows {
            ForEach(rows) { row in
                DiffLineRow(
                    row: row, comment: comment.map { start in { start(row) } },
                    chosen: chosen == row.id, choose: choose.map { pick in { pick(row) } }
                )
                ForEach(threads(at: row)) { thread in
                    DiffThread(
                        thread: thread,
                        reply: reply.map { start in { start(thread.id) } },
                        resolution: resolution?(thread),
                        gitHub: gitHub
                    )
                }
            }
        } else {
            ProgressView().frame(maxWidth: .infinity).padding()
        }
    }

    /// The threads about this line: on the new side for an added or
    /// unchanged line, on the old side for a removed one.
    private func threads(at row: Diff.Row) -> [PullChangesModel.ThreadPreview] {
        guard !threads.isEmpty else { return [] }
        switch row.kind {
        case .removed: return row.old.flatMap { threads[.init(side: "LEFT", line: $0)] } ?? []
        case .added, .context: return row.new.flatMap { threads[.init(side: "RIGHT", line: $0)] } ?? []
        default: return []
        }
    }
}

/// One line of a patch: its numbers on both sides, then the line itself,
/// tinted as added or removed. A hunk's header reads as a quiet band.
struct DiffLineRow: View {
    let row: Diff.Row
    /// Starts a review comment on this line; nil where none can be written.
    var comment: (() -> Void)?
    /// This line is the one chosen to act on.
    var chosen = false
    /// Chooses this line; nil while lines are not being chosen, when the
    /// row stays plain text, as quiet as without the mode.
    var choose: (() -> Void)?
    @ScaledMetric(relativeTo: .caption2) private var gutter: CGFloat = 30
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        if row.kind == .hunk {
            Text(row.text)
                .font(.caption.monospaced())
                .foregroundStyle(Theme.inkDim)
                .lineLimit(1)
                .padding(.horizontal, Space.block + 4)
                .padding(.vertical, Space.tight + 1)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.accentColor.opacity(0.07))
        } else if let choose, line != nil {
            // a button while choosing: a tap, Full Keyboard Access and
            // VoiceOver all reach it, and a drag still scrolls.
            Button(action: choose) { content.contentShape(.rect) }
                .buttonStyle(.plain)
                .accessibilityAddTraits(chosen ? .isSelected : [])
                .accessibilityActions { actions }
        } else {
            content
        }
    }

    /// Its number, by which it is spoken of: the new side's, else the old.
    private var line: Int? {
        row.kind == .note ? nil : row.new ?? row.old
    }

    private var content: some View {
        Group {
            if typeSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: Space.hair) {
                    if !metadata.isEmpty {
                        Text(metadata)
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(tint ?? Theme.inkDim)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    code
                }
                .padding(.leading, Space.close)
                .padding(.vertical, Space.tight)
            } else {
                HStack(alignment: .firstTextBaseline, spacing: 0) {
                    number(row.old)
                    number(row.new)
                    Text(sign)
                        .foregroundStyle(tint ?? Theme.inkDim)
                        .frame(width: 14)
                    code
                }
            }
        }
        .font(.footnote.monospaced())
        // code is no language: typeset as English, a wrapped line
        // was hyphenated, as `error.-` then `code`.
        .typesettingLanguage(.explicit(Locale.Language(identifier: "zxx")))
        .padding(.vertical, 1)
        .padding(.trailing, typeSize.isAccessibilitySize ? Space.close : Space.block)
        .background(tint.map { $0.opacity(0.12) } ?? .clear)
        .overlay(alignment: .leading) {
            if chosen {
                Rectangle().fill(Color.accentColor).frame(width: 3)
            }
        }
        .contextMenu {
            if let comment, let line {
                Button("Comment on Line \(line)", systemImage: "text.bubble", action: comment)
            }
            Button("Copy Line", systemImage: "doc.on.doc", action: copy)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(accessibility)
        .accessibilityActions { actions }
    }

    private var code: some View {
        Text(row.text.isEmpty ? " " : row.text)
            .foregroundStyle(row.kind == .note ? Theme.inkDim : Theme.ink)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var sideNumbers: [String] {
        guard row.kind != .note else { return [] }
        return [row.old.map { "Old \($0)" }, row.new.map { "New \($0)" }].compactMap(\.self)
    }

    private var metadata: String {
        (sideNumbers + (sign.isEmpty ? [] : [sign])).joined(separator: "  ")
    }

    /// The menu's actions, named, for VoiceOver's actions rotor: none of
    /// them needs a long-press to find.
    @ViewBuilder private var actions: some View {
        if let comment, let line {
            Button("Comment on Line \(line)", action: comment)
        }
        Button("Copy Line", action: copy)
    }

    private func copy() {
        UIPasteboard.general.string = row.text
    }

    private func number(_ value: Int?) -> some View {
        Text(value.map(String.init) ?? "")
            .font(.caption2.monospacedDigit())
            // a line number is read to refer to the code: quiet, not faint.
            .foregroundStyle(Theme.inkDim)
            .frame(width: gutter, alignment: .trailing)
            .padding(.trailing, Space.tight)
    }

    private var sign: String {
        switch row.kind {
        case .added: "+"
        case .removed: "−"
        default: ""
        }
    }

    private var tint: Color? {
        switch row.kind {
        case .added: Theme.running
        case .removed: Theme.failed
        default: nil
        }
    }

    private var accessibility: String {
        let what = switch row.kind {
        case .added: "Added line"
        case .removed: "Removed line"
        default: "Line"
        }
        let sides = sideNumbers.isEmpty ? "" : ", " + sideNumbers.joined(separator: ", ")
        return "\(what)\(line.map { " \($0)" } ?? "")\(sides): \(row.text)"
    }
}

/// A review thread under the line it is about: who said what, briefly.
struct DiffThread: View {
    let thread: PullChangesModel.ThreadPreview
    var reply: (() -> Void)?
    var resolution: ThreadResolutionControl?
    var gitHub: GitHubMarkdown?
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        VStack(alignment: .leading, spacing: Space.tight) {
            if let root = thread.root {
                preview(root)
            }
            if thread.omittedReplies > 0 {
                let count = thread.omittedReplies
                Text("\(count) earlier \(count == 1 ? "reply" : "replies")")
                    .font(.caption)
                    .foregroundStyle(Theme.inkDim)
            }
            ForEach(thread.replies) { comment in
                preview(comment)
            }
            if thread.resolved || reply != nil || resolution != nil {
                let layout = typeSize.isAccessibilitySize
                    ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout())
                layout {
                    if thread.resolved {
                        Label("Resolved", systemImage: "checkmark.circle")
                            .font(.caption)
                            .foregroundStyle(Theme.inkDim)
                    }
                    if !typeSize.isAccessibilitySize {
                        Spacer(minLength: 0)
                    }
                    if let reply {
                        Button(action: reply) {
                            Text("Reply")
                                .font(.footnote.weight(.semibold))
                                .frame(minWidth: 44, minHeight: 44)
                                .contentShape(.rect)
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(Color.accentColor)
                        .accessibilityIdentifier("reply-to-thread-\(thread.id)")
                    }
                    resolution
                }
            }
        }
        .padding(Space.block)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.raised, in: .rect(cornerRadius: Radius.card))
        .overlay(RoundedRectangle(cornerRadius: Radius.card).stroke(Theme.border))
        .padding(.horizontal, Space.block)
        .padding(.vertical, Space.tight)
    }

    private func preview(_ comment: PullChangesModel.ThreadPreview.Comment) -> some View {
        VStack(alignment: .leading, spacing: Space.hair) {
            Text(comment.author)
                .font(.caption.weight(.semibold))
                .foregroundStyle(Theme.ink)
            if let gitHub {
                gitHub.photos(
                    "",
                    source: .init(.inline, id: comment.id),
                    revision: GitHubImageProof.currentRevision(
                        comment.previewRevision,
                        id: comment.id,
                        live: gitHub.liveInlineRevisions
                    ),
                    excerpt: comment.text
                ) {
                    GitHubPhotoProse(text: comment.text)
                        .font(.footnote)
                        .foregroundStyle(Theme.ink)
                        .lineLimit(4)
                }
            } else {
                Text(MarkdownText.imageLinks(comment.text)).font(.footnote).lineLimit(4)
            }
        }
    }
}
