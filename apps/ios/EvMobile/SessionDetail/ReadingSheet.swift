import SwiftUI

/// A long message, whole: prose that wraps, to read and select. The feed
/// shows such a message folded, and this is where it unfolds, so no row
/// of the feed grows screens tall.
struct ReadingSheet: View {
    let reading: Reading
    @Environment(\.dismiss) private var dismiss
    @State private var copied = false

    /// The message by paragraph, so a very long one is drawn a piece at a
    /// time and not as one view.
    private var paragraphs: [Substring] {
        reading.text.split(separator: "\n\n", omittingEmptySubsequences: true)
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: Space.block) {
                    if reading.markdown {
                        MarkdownText(source: reading.text)
                    } else {
                        ForEach(Array(paragraphs.enumerated()), id: \.offset) { _, paragraph in
                            Text(paragraph)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                }
                .textSelection(.enabled)
                .padding()
            }
            .background(Theme.background)
            .navigationTitle(reading.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(role: .close) { dismiss() }
                }
                ToolbarItem(placement: .primaryAction) {
                    Button(copied ? "Copied" : "Copy", systemImage: copied ? "checkmark" : "doc.on.doc") {
                        UIPasteboard.general.string = reading.text
                        copied = true
                    }
                    .contentTransition(.symbolEffect(.replace))
                }
            }
            .sensoryFeedback(.success, trigger: copied)
        }
        .presentationDetents([.medium, .large])
    }
}
