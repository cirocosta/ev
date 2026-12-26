import SwiftUI

struct GitHubDisclosureRow: View {
    let summary: String?
    let source: String
    let initiallyExpanded: Bool
    let gitHub: GitHubMarkdown
    @Environment(\.githubPhotoRendering) private var photos
    @State private var manualExpansion: Bool?
    @State private var prepared: Preparation?

    private struct Preparation: Equatable {
        let source: String
        let page: URL?

        static func == (lhs: Self, rhs: Self) -> Bool {
            lhs.page == rhs.page && lhs.source.utf8.elementsEqual(rhs.source.utf8)
        }
    }

    var body: some View {
        DisclosureGroup(isExpanded: Binding(
            get: { manualExpansion ?? initiallyExpanded },
            set: { manualExpansion = $0 }
        )) {
            if manualExpansion ?? initiallyExpanded {
                content
            }
        } label: {
            GitHubDisclosureButton.title(summary)
        }
        .disclosureGroupStyle(GitHubDisclosureStyle())
        .onChange(of: gitHub.page) { _, page in
            if prepared?.page != page {
                prepared = nil
            }
        }
    }

    private var content: some View {
        let request = Preparation(source: source, page: gitHub.page)
        return Group {
            // Keep nested disclosure views mounted until the new source is ready.
            if let prepared, prepared.page == request.page {
                Group {
                    if let photos {
                        gitHub.photos(
                            prepared.source, source: photos.target, revision: photos.revision,
                            enabled: photos.enabled && prepared == request
                        ) {
                            MarkdownText(source: prepared.source, gitHub: gitHub)
                        }
                    } else {
                        MarkdownText(source: prepared.source, gitHub: gitHub)
                            .environment(\.githubPhotoRendering, nil)
                    }
                }
                .padding(.top, Space.close)
            } else {
                Color.clear.frame(height: 0).accessibilityHidden(true)
            }
        }
        .task(id: request) {
            guard prepared != request else { return }
            await MarkdownText.prepare([request.source], gitHub: gitHub)
            guard !Task.isCancelled else { return }
            prepared = request
        }
    }
}

/// The header alone is a button. A nested disclosure can then handle its
/// own tap even when both groups share a List row.
private struct GitHubDisclosureStyle: DisclosureGroupStyle {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            GitHubDisclosureButton(expanded: configuration.isExpanded) {
                withAnimation(Motion.toggle(reduceMotion)) { configuration.isExpanded.toggle() }
            } label: {
                configuration.label
            }

            if configuration.isExpanded {
                configuration.content
            }
        }
    }
}

struct GitHubDisclosureButton<Label: View>: View {
    let expanded: Bool
    let toggle: () -> Void
    @ViewBuilder let label: () -> Label
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button(action: toggle) {
            HStack {
                label()
                Spacer(minLength: Space.close)
                Image(systemName: expanded ? "chevron.down" : "chevron.forward")
                    .font(.subheadline.weight(.semibold))
                    .contentTransition(.symbolEffect(.replace))
                    .animation(Motion.toggle(reduceMotion), value: expanded)
                    .accessibilityHidden(true)
            }
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityValue(expanded ? "Expanded" : "Collapsed")
    }
}

extension GitHubDisclosureButton where Label == Text {
    static func title(_ summary: String?) -> Text {
        guard let summary else { return Text("Details").font(.summaryTitle) }
        var title = MarkdownText.styled(summary)
        title.link = nil
        return Text(title).font(.summaryTitle)
    }
}
