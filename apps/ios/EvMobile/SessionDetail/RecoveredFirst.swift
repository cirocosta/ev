import SwiftUI

/// A session's first message that an earlier launch kept and may never
/// have sent (#1566), offered above the composer. The card shows its
/// start; Review shows all of it, with Send and Discard, so nothing is
/// sent that the person has not read. It stays until they choose, or
/// until the journal shows it arrived after all.
struct RecoveredFirst: View {
    let input: FirstInput
    let send: () -> Void
    let discard: () -> Void
    @State private var reviewing = false

    var body: some View {
        Button { reviewing = true } label: {
            HStack(alignment: .firstTextBaseline, spacing: Space.block) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Recovered message")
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
            RecoveredReview(input: input) {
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
            }
            .safeAreaInset(edge: .bottom) {
                HStack(spacing: Space.block) {
                    Button("Discard", role: .destructive, action: discard)
                        .accessibilityIdentifier("recovered-discard")
                    Spacer()
                    Button("Send", action: send)
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("recovered-send")
                }
                .padding(Space.block + 4)
            }
            .background { Theme.background.ignoresSafeArea() }
            .navigationTitle("Recovered message")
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
