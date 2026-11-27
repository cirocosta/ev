import SwiftUI

struct GitHubDisclosureRow: View {
    struct Identity: Hashable {
        let summary: String?
        let source: String
    }

    let summary: String?
    let source: String
    let initiallyExpanded: Bool
    let gitHub: GitHubMarkdown
    @State private var expanded: Bool
    @State private var prepared = false

    init(summary: String?, source: String, initiallyExpanded: Bool, gitHub: GitHubMarkdown) {
        self.summary = summary
        self.source = source
        self.initiallyExpanded = initiallyExpanded
        self.gitHub = gitHub
        _expanded = State(initialValue: initiallyExpanded)
    }

    var body: some View {
        DisclosureGroup(isExpanded: $expanded) {
            if expanded {
                Group {
                    if prepared {
                        MarkdownText(source: source, gitHub: gitHub)
                            .padding(.top, Space.close)
                    } else {
                        Color.clear.frame(height: 0).accessibilityHidden(true)
                    }
                }
                .task {
                    guard !prepared else { return }
                    await MarkdownText.prepare([source], gitHub: gitHub)
                    guard !Task.isCancelled else { return }
                    prepared = true
                }
            }
        } label: {
            title
                .font(.body.weight(.medium))
                .frame(minHeight: 44, alignment: .leading)
        }
        .onChange(of: initiallyExpanded) { _, open in expanded = open }
    }

    private var title: Text {
        guard let summary else { return Text("Details") }
        var title = MarkdownText.styled(summary)
        title.link = nil
        return Text(title)
    }
}
