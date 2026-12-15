import EvKit
import SwiftUI

/// A session's first message that an earlier launch kept and may never
/// have sent (#1566), offered above the composer. The card shows its
/// start; Review shows all of it, with Send and Discard, so nothing is
/// sent that the person has not read. It stays until they choose, or
/// until the journal shows it arrived after all.
struct RecoveredFirst: View {
    let input: FirstInput
    var discarded = false
    var needsIdentity = false
    var canEdit = true
    /// Where its uploaded images are read from, for their previews.
    var source: (client: EvClient, session: String)?
    let send: () -> Void
    let discard: () -> Void
    @State private var reviewing = false

    var body: some View {
        Button { reviewing = true } label: {
            HStack(alignment: .firstTextBaseline, spacing: Space.block) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(discarded ? "Discarded message" : "Recovered message")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Theme.inkDim)
                    Text(input.summary)
                        .font(.callout)
                        .foregroundStyle(Theme.ink)
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)
                }
                Spacer(minLength: 0)
                Text("Review").fontWeight(.semibold)
            }
            .padding(Space.block)
            .background(Theme.raised, in: .rect(cornerRadius: 14))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, Space.block)
        .accessibilityIdentifier("recovered-review")
        .sheet(isPresented: $reviewing) {
            RecoveredReview(
                input: input,
                discarded: discarded,
                needsIdentity: needsIdentity,
                canEdit: canEdit,
                source: source
            ) {
                reviewing = false
                send()
            } discard: {
                reviewing = false
                discard()
            }
        }
    }
}

/// All of a recovered message, to read before it is sent.
private struct RecoveredReview: View {
    let input: FirstInput
    let discarded: Bool
    let needsIdentity: Bool
    let canEdit: Bool
    let source: (client: EvClient, session: String)?
    let send: () -> Void
    let discard: () -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                Text(input.summary)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(Space.block + 4)
                    .accessibilityIdentifier("recovered-text")
                if needsIdentity {
                    Text(LocalizedStringKey(
                        "The original message may already have arrived. Copy it to a new draft only "
                            + "if you want to send it again. The original stays saved until you discard it."
                    ))
                    .foregroundStyle(Theme.inkDim)
                    .padding(.horizontal, Space.block + 4)
                }
                // the photos Send will upload or send, each to see first.
                RecoveredPhotos(input: input, source: source)
                    .padding(.horizontal, Space.block + 4)
            }
            .safeAreaInset(edge: .bottom) {
                HStack(spacing: Space.block) {
                    Button("Discard", role: .destructive, action: discard)
                        .accessibilityIdentifier("recovered-discard")
                    Spacer()
                    Button(discarded || needsIdentity ? "Copy to draft" : "Send", action: send)
                        .disabled((discarded || needsIdentity) && !canEdit)
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("recovered-send")
                }
                .padding(Space.block + 4)
            }
            .background { Theme.background.ignoresSafeArea() }
            .navigationTitle(discarded ? "Discarded message" : "Recovered message")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { dismiss() }
                }
            }
        }
        .presentationDetents([.medium, .large])
    }
}

extension FirstInput {
    /// Its words, and its images when it has any: an image-only message
    /// is not an empty one.
    var summary: String {
        let images = max(attachments.count, photos.count)
        let count = images == 0 ? "" : "\(images) image\(images == 1 ? "" : "s")"
        return [text, count].filter { !$0.isEmpty }.joined(separator: " · ")
    }
}

/// The images of a recovered message: kept bytes not yet uploaded are
/// previewed from the bytes, uploaded ones from the session. Each is
/// numbered for VoiceOver, and one without a preview says so.
private struct RecoveredPhotos: View {
    let input: FirstInput
    let source: (client: EvClient, session: String)?
    @State private var previews: [UIImage?] = []

    var body: some View {
        if !input.photos.isEmpty {
            let count = input.photos.count
            Flow(spacing: Space.tight, lineSpacing: Space.tight) {
                ForEach(Array(input.photos.indices), id: \.self) { i in
                    let label = count == 1 ? "Saved photo" : "Saved photo \(i + 1) of \(count)"
                    tile(previews.indices.contains(i) ? previews[i] : nil, label: label)
                        .accessibilityIdentifier("recovered-photo-\(i + 1)")
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .task(id: input.id) {
                let photos = input.photos
                // decoded small, off the main actor.
                previews = await Task.detached { photos.map { Composer.thumbnail($0.bytes) } }.value
            }
        } else if !input.attachments.isEmpty {
            if let source {
                SentPhotos(
                    client: source.client, session: source.session, attachments: input.attachments, name: "Saved photo"
                )
            } else {
                let count = input.attachments.count
                Label("\(count) saved photo\(count == 1 ? "" : "s")", systemImage: "photo")
                    .foregroundStyle(Theme.inkDim)
            }
        }
    }

    /// One kept photo, or its place, said to have no preview.
    private func tile(_ preview: UIImage?, label: String) -> some View {
        Group {
            if let preview {
                Image(uiImage: preview).resizable().scaledToFill()
                    .accessibilityLabel(label)
            } else {
                Image(systemName: "photo")
                    .foregroundStyle(Theme.inkDim)
                    .accessibilityLabel(previews.isEmpty ? "\(label), loading" : "\(label), preview unavailable")
            }
        }
        .frame(width: 96, height: 96)
        .background(Theme.fill)
        .clipShape(.rect(cornerRadius: Radius.card))
    }
}
