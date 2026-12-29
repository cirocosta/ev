import AssistantKit
import SwiftUI

struct ActivityRow: View {
    let title: String
    let failures: Int
    let line: ActivityRun.Line?
    let expanded: Bool
    var preview: (() -> Void)?
    let toggle: (String?) -> Void

    var body: some View {
        Group {
            if let line {
                if line.calls > 0 {
                    disclosure(label: line.title, section: line.id) {
                        symbol(line)
                        Text(verbatim: line.title)
                            .lineLimit(2).frame(maxWidth: .infinity, alignment: .leading)
                        let count = line.calls == 1 ? "1 call" : "\(line.calls) calls"
                        Text(verbatim: line.failed ? count + " · failed" : count)
                            .font(.callout).foregroundStyle(line.failed ? Color.red : .secondary)
                            .fixedSize()
                        chevron
                    }
                } else {
                    HStack(spacing: 7) {
                        detail(line)
                        if let preview {
                            Button("Preview File", systemImage: "doc.text.magnifyingglass", action: preview)
                                .buttonStyle(.plain).labelStyle(.iconOnly)
                                .foregroundStyle(.secondary).help("Preview File")
                        }
                    }
                }
            } else {
                disclosure(label: title) {
                    chevron
                    Text(verbatim: title).fontWeight(.medium).lineLimit(1)
                    if failures > 0 {
                        Text("\(failures) failed").foregroundStyle(.red).fixedSize()
                    }
                    Spacer(minLength: 0)
                }
            }
        }
        .font(.system(size: 13))
        .padding(.leading, line == nil ? 7 : line?.parent == nil ? 27 : 47)
        .padding(.trailing, 10)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var chevron: some View {
        Image(systemName: expanded ? "chevron.down" : "chevron.right")
            .font(.system(size: 10, weight: .semibold)).foregroundStyle(.secondary)
            .frame(width: 12).accessibilityHidden(true)
    }

    private func symbol(_ line: ActivityRun.Line) -> some View {
        Image(systemName: line.symbol)
            .foregroundStyle(line.failed ? Color.red : .secondary)
            .frame(width: 15).accessibilityHidden(true)
    }

    private func disclosure(
        label: String, section: String? = nil, @ViewBuilder content: () -> some View,
    ) -> some View {
        Button { toggle(section) } label: {
            HStack(spacing: 7, content: content)
                .frame(minHeight: 22).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityValue(expanded ? "Expanded" : "Collapsed")
        .help(label)
    }

    private func detail(_ line: ActivityRun.Line) -> some View {
        let words = line.words
        let subject = Text(verbatim: line.subject.isEmpty ? "" : " " + line.subject).foregroundColor(.secondary)
        return HStack(alignment: .firstTextBaseline, spacing: 7) {
            symbol(line)
            Text("\(line.title)\(subject)")
                .lineLimit(line.subject.isEmpty ? 3 : 1)
                .truncationMode(line.subject.isEmpty ? .tail : .middle)
                .frame(maxWidth: .infinity, alignment: .leading)
                .help(words)
            if !line.note.isEmpty {
                Text(verbatim: line.note).font(.callout.monospacedDigit())
                    .foregroundStyle(line.failed ? Color.red : .secondary)
                    .lineLimit(1).layoutPriority(1)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(Text(verbatim: words))
        .accessibilityValue(Text(verbatim: line.note))
        .contextMenu {
            Button("Copy", systemImage: "doc.on.doc") { line.copy(to: .general) }
        }
    }
}

extension ActivityRun.Line {
    var words: String {
        subject.isEmpty ? title : "\(title) \(subject)"
    }

    @MainActor func copy(to board: NSPasteboard) {
        board.clearContents()
        board.setString(words, forType: .string)
    }
}
