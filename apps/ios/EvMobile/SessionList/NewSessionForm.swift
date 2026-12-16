import EvKit
import SwiftUI

/// The new-session page layout; the parent owns the draft and start lifecycle.
struct NewSessionForm<Choices: View, Notes: View, ComposerContent: View>: View {
    let mode: Draft.Mode?
    let issues: [EvClient.GitHubIssueInput]
    let photos: DraftPhotos
    let progress: String?
    let error: String?
    @Binding var focused: Bool
    @State private var revealed = false
    @State private var scrollPosition = ScrollPosition()
    @ViewBuilder let choices: () -> Choices
    @ViewBuilder let notes: () -> Notes
    @ViewBuilder let composer: () -> ComposerContent

    init(
        mode: Draft.Mode?, issues: [EvClient.GitHubIssueInput], photos: DraftPhotos,
        progress: String?, error: String?, focused: Binding<Bool>,
        @ViewBuilder choices: @escaping () -> Choices,
        @ViewBuilder notes: @escaping () -> Notes,
        @ViewBuilder composer: @escaping () -> ComposerContent
    ) {
        self.mode = mode
        self.issues = issues
        self.photos = photos
        self.progress = progress
        self.error = error
        _focused = focused
        self.choices = choices
        self.notes = notes
        self.composer = composer
    }

    var body: some View {
        // one screen while it fits; past that, at large text or over a
        // keyboard, it scrolls, and the field keeps its focus (#1542).
        NewSessionViewport { height in
            ScrollView {
                VStack(spacing: 6) {
                    Spacer()
                    NewSessionHeading(mode: mode)
                    choices()
                        .padding(.top, Space.block)
                    if !issues.isEmpty {
                        Label(
                            issues.count == 1 ? "Issue #\(issues[0].number)" : "\(issues.count) issues",
                            systemImage: "smallcircle.filled.circle"
                        )
                        .font(.footnote)
                        .foregroundStyle(Theme.inkDim)
                        .accessibilityIdentifier("issue-inputs")
                    }
                    if !photos.isEmpty {
                        StartPhotoStrip(photos: photos.items, preparing: photos.preparing, remove: photos.remove)
                            .padding(.top, Space.close)
                    }
                    notes()
                    composer()
                        // the page centers its lines; what is typed starts at the edge.
                        .multilineTextAlignment(.leading)
                        .padding(.top, Space.close)
                    if let progress {
                        // the slow part of starting from a repository, said as it
                        // happens: a fetch, or a copy from another machine.
                        Text(progress)
                            .font(.footnote)
                            .foregroundStyle(.primary)
                            .shimmering()
                            .contentTransition(.opacity)
                            .transition(.opacity)
                            .accessibilityIdentifier("progress")
                            .padding(.horizontal, 32)
                            .padding(.top, Space.close)
                    }
                    Spacer()
                    if let error {
                        Text(error)
                            .font(.footnote)
                            .foregroundStyle(Theme.failed)
                            .padding(.horizontal, 32)
                            .padding(.bottom, 8)
                    }
                }
                .multilineTextAlignment(.center)
                .frame(maxWidth: .infinity, minHeight: height)
                // a tap on the page's empty paper puts the keyboard away.
                .background { Color.clear.contentShape(.rect).onTapGesture { focused = false } }
            }
            .scrollBounceBehavior(.basedOnSize)
            .defaultScrollAnchor(focused ? .bottom : nil, for: .sizeChanges)
            .scrollPosition($scrollPosition)
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: height) { previous, current in
                // the editing viewport opens with the action in view: held
                // sideways, or at large text, where the composer and Start
                // otherwise sat under the keyboard. once per focus: a drag
                // that starts to put the keyboard away and comes back keeps
                // the place the person scrolled to.
                guard focused, !revealed, current < previous else { return }
                revealed = true
                scrollPosition.scrollTo(edge: .bottom)
            }
            .onChange(of: focused) { revealed = false }
            .accessibilityIdentifier("new-session-page")
        }
    }
}
