#if DEBUG
    import EvKit
    import SwiftUI

    /// What an archive asks or says before it stops anything, from
    /// fixtures: subagents that block it, a turn that started since the
    /// person looked, and an older session whose subagents cannot be
    /// stopped with it. The questions are the menu's own.
    struct ArchiveGallery: View {
        /// Named as the gallery's sections are.
        enum Part: String {
            case blocked = "archive-blocked", moved = "archive-moved", legacy = "archive-legacy"
        }

        let part: Part
        @State private var confirming = false
        @State private var blocked: SessionMenu.Blocked?

        var body: some View {
            VStack(alignment: .leading, spacing: Space.block) {
                Text(caption.uppercased())
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(Theme.faint)
                if part == .legacy {
                    SessionErrorLine(text: ErrorText(summary: SessionMenu.legacyMessage(2))) {}
                }
            }
            .frame(maxWidth: .infinity, minHeight: 320, alignment: .topLeading)
            .modifier(ArchiveQuestions(
                confirming: $confirming, movedOn: true, blocked: $blocked,
                stopTurn: {}, stopChildren: { _ in }, cancel: {}
            ))
            .task {
                // asked once the page shows, as the menu asks after a tap.
                switch part {
                case .blocked:
                    blocked = .init(stop: StopChildren(incarnation: "i1", children: ["c1", "c2"]), turn: "")
                case .moved: confirming = true
                case .legacy: break
                }
            }
        }

        private var caption: String {
            switch part {
            case .blocked: "Two subagents keep the archive from closing"
            case .moved: "A turn started since the person looked"
            case .legacy: "An older session: its subagents are stopped by hand"
            }
        }
    }
#endif
