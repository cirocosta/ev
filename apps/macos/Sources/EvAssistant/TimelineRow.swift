import AssistantKit
import SwiftUI

extension Timeline {
    private static let maximumContentWidth: CGFloat = 740
    private static let horizontalPadding: CGFloat = 26

    /// Beyond this width the row moves, but its content does not rewrap.
    static func measurementWidth(_ width: CGFloat) -> CGFloat {
        min(width, maximumContentWidth + 2 * horizontalPadding)
    }

    func row(_ number: Int, width: CGFloat) -> some View {
        VStack(spacing: 10) {
            content(number)
        }
        .frame(maxWidth: Self.maximumContentWidth)
        .padding(.horizontal, Self.horizontalPadding)
        .padding(.vertical, 5)
        .frame(width: Self.measurementWidth(width))
    }

    @ViewBuilder private func content(_ number: Int) -> some View {
        let location = outline.locate(number - start)
        let index = location.index
        if index < 0 {
            Earlier(book: book)
        } else if index < view.rows.count {
            let row = view.rows[index]
            if location.line == nil, let date = stamp(at: index) {
                Stamp(date: date)
            }
            if let run = row.run {
                let id = row.id
                ActivityRow(
                    title: run.title, failures: run.failures,
                    line: location.line, expanded: location.expanded, preview: preview(location.line),
                ) { [disclose] section in
                    disclose(id, section)
                }
            } else {
                Bubble(
                    row: row, daemon: book.daemon, key: WorkspaceKey(view), workspace: workspace,
                ) { [selection = $selection] card in
                    selection.wrappedValue = CardSheet.Selection(card: card)
                }
            }
        } else if let reply = view.reply, index < view.parts {
            let part = index - view.rows.count
            Prose(block: reply.blocks[part], streaming: true)
                .reply(
                    first: part == 0,
                    last: part == reply.blocks.count - 1,
                    workspace: workspace,
                    key: WorkspaceKey(view),
                )
        } else if let caption = caption(at: number) {
            SpokenBubble(text: caption.text, mine: caption.mine)
        } else if work {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(view.activity.isEmpty ? "Working…" : view.activity)
                    .foregroundStyle(.secondary).lineLimit(2)
                Spacer()
            }.font(.callout).padding(.horizontal, 10)
        } else {
            Greeting(book: book, draft: page.draft)
        }
    }

    private func preview(_ line: ActivityRun.Line?) -> (() -> Void)? {
        guard let file = line?.file, let workspace,
              let path = FileReference.relative(file, root: view.cwd) else { return nil }
        let key = WorkspaceKey(view)
        return { workspace.preview(FileReference(path), for: key) }
    }
}

private struct Earlier: View {
    let book: Notebook

    var body: some View {
        Button("Show Earlier Messages") { Task { await book.previous() } }
            .buttonStyle(.link)
            .disabled(book.opening).padding(.vertical, 6)
    }
}
