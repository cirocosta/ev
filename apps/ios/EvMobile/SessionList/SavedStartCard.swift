import SwiftUI
import UIKit

/// A start that may already have made its session, whose saved message
/// differs from the draft (#1568): after a lost create reply, a failed
/// upload, or a relaunch while its request was out. It shows the saved
/// words and photos; Resume sends them under the start's own id, Use
/// Draft sends the draft as it is now under that same id. Nothing goes
/// until the person chooses.
struct SavedStartCard: View {
    let attempt: Attempt
    let machine: String
    let busy: Bool
    let resume: () -> Void
    let useDraft: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: Space.item) {
            Text("Unfinished start on \(machine)")
                .font(.caption.weight(.semibold))
                .foregroundStyle(Theme.inkDim)
            if let text = attempt.prompt?.message, !text.isEmpty {
                Text(text)
                    .font(.callout)
                    .foregroundStyle(Theme.ink)
                    .lineLimit(2)
            }
            if !attempt.photos.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(attempt.photos) { item in
                            Group {
                                if let preview = item.photo.preview {
                                    Image(uiImage: preview).resizable().scaledToFill()
                                } else {
                                    Image(systemName: "photo").foregroundStyle(Theme.inkDim)
                                }
                            }
                            .frame(width: 40, height: 40)
                            .background(Theme.fill)
                            .clipShape(.rect(cornerRadius: 8))
                        }
                    }
                }
                .accessibilityLabel("\(attempt.photos.count) saved photo\(attempt.photos.count == 1 ? "" : "s")")
            }
            HStack {
                Button("Use Draft", action: useDraft)
                    .accessibilityIdentifier("saved-start-draft")
                Spacer()
                Button("Resume", action: resume)
                    .buttonStyle(.borderedProminent)
                    .accessibilityIdentifier("saved-start-resume")
            }
            .disabled(busy)
        }
        .multilineTextAlignment(.leading)
        .padding(Space.block)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.raised, in: .rect(cornerRadius: 14))
        .padding(.horizontal, Space.card)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("saved-start")
    }
}

#if DEBUG
    /// A synthetic photo for tests that cannot reach the photo library:
    /// `EV_START_PHOTO_FIXTURE` puts one in a new draft.
    enum StartPhotoFixture {
        static var isOn: Bool {
            ProcessInfo.processInfo.environment["EV_START_PHOTO_FIXTURE"] != nil
        }

        static var png: Data {
            UIGraphicsImageRenderer(size: CGSize(width: 200, height: 200)).pngData { context in
                UIColor.systemRed.setFill()
                context.fill(CGRect(x: 0, y: 0, width: 200, height: 200))
            }
        }
    }
#endif
