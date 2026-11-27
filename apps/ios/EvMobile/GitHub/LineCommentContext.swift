import EvKit
import SwiftUI

struct LineCommentContext: View {
    let anchor: GitHub.Anchor
    let preview: String?
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        // what the comment is about, as the diff showed it.
        Section {
            Label {
                VStack(alignment: .leading, spacing: Space.hair) {
                    Text(anchor.path)
                        .font(.footnote.monospaced())
                        .lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
                        .truncationMode(.head)
                        .accessibilityIdentifier("line-comment-path")
                    Text("Line \(anchor.line), \(anchor.side == "LEFT" ? "as it was" : "as it is now")")
                        .font(.caption)
                        .foregroundStyle(Theme.inkDim)
                    if let preview {
                        Text(preview.allSatisfy(\.isWhitespace) ? "Blank line" : preview)
                            .font(.footnote.monospaced())
                            .foregroundStyle(Theme.ink)
                            .typesettingLanguage(.explicit(Locale.Language(identifier: "zxx")))
                            .lineLimit(2)
                            .truncationMode(.middle)
                            .padding(.top, Space.hair)
                            .accessibilityIdentifier("line-comment-code")
                    }
                }
            } icon: {
                Image(systemName: "text.bubble")
            }
        }
    }
}
