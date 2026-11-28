import EvKit
import SwiftUI

struct CommentRow: View {
    let comment: GitHub.Comment
    let gitHub: GitHubMarkdown
    var editable = true
    var headerOnly = false
    let edit: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: Space.close) {
            HStack {
                DiscussionHeader(author: comment.author?.login, time: comment.createdAt)
                Spacer(minLength: Space.close)
                if editable, comment.editable == true {
                    Button(action: edit) {
                        Label("Edit", systemImage: "pencil")
                            .labelStyle(.iconOnly)
                            .frame(minWidth: 44, minHeight: 44)
                    }
                    .buttonStyle(.borderless)
                    .padding(.vertical, -Space.close)
                }
            }
            if !headerOnly {
                gitHub
                    .photos(comment.body, source: .init(.comment, id: comment.id), revision: comment.previewRevision) {
                        MarkdownText(source: comment.body, gitHub: gitHub)
                    }
            }
        }
        .padding(.vertical, Space.tight)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("comment-\(comment.id)")
    }
}

struct ThreadRow: View {
    let thread: GitHub.Thread
    let gitHub: GitHubMarkdown
    var discussion: PullDiscussion?
    let reply: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            let layout = typeSize
                .isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading, spacing: 6)) :
                AnyLayout(HStackLayout(spacing: 6))
            layout {
                Text(anchor)
                    .font(.caption.monospaced())
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(typeSize.isAccessibilitySize ? nil : 1)
                    .fixedSize(horizontal: false, vertical: true)
                if thread.outdated {
                    Text("Outdated").font(.caption2.weight(.semibold)).foregroundStyle(Theme.waiting)
                }
                if thread.resolved == true {
                    Text("Resolved").font(.caption2.weight(.semibold)).foregroundStyle(Theme.running)
                }
                if !typeSize.isAccessibilitySize {
                    Spacer(minLength: 0)
                }
                Button("Reply", action: reply)
                    .font(.footnote)
                    .buttonStyle(.borderless)
                    .accessibilityIdentifier("reply-to-thread-\(thread.id)")
                if let discussion {
                    ThreadResolutionControl(discussion: discussion, root: thread.id, target: thread.resolutionTarget)
                }
            }
            ForEach(thread.comments) { comment in
                VStack(alignment: .leading, spacing: Space.close) {
                    DiscussionHeader(author: comment.author?.login, time: comment.createdAt)
                    gitHub.photos(
                        comment.body,
                        source: .init(.inline, id: comment.id),
                        revision: comment.previewRevision
                    ) {
                        MarkdownText(source: comment.body, gitHub: gitHub)
                    }
                }
                .padding(.top, Space.item)
            }
        }
        .padding(.vertical, 2)
    }

    /// The file and line; an outdated anchor shows the line it had.
    private var anchor: String {
        let line = thread.line ?? thread.originalLine
        return [thread.path, line.map { "line \($0)" }].compactMap(\.self).joined(separator: " · ")
    }
}

struct DiscussionHeader: View {
    let author: String?
    let time: String?
    var status: String?

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                fields
            }
            .fixedSize(horizontal: true, vertical: false)
            VStack(alignment: .leading, spacing: Space.hair) {
                fields
            }
        }
        .font(.footnote)
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder private var fields: some View {
        Text(author ?? "someone")
            .fontWeight(.semibold)
        if let status, !status.isEmpty {
            Text(status).foregroundStyle(Theme.inkDim)
        }
        if let date = time.flatMap(EvTime.parse) {
            Text(date, format: .dateTime.month(.abbreviated).day().year().hour().minute())
                .foregroundStyle(Theme.inkDim)
        }
    }
}
