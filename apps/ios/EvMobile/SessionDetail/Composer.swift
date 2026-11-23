import EvKit
import ImageIO
import PhotosUI
import SwiftUI

struct Composer: View {
    let model: SessionModel
    /// Starts a conversation by voice; nil where there is none to start.
    let startLive: () -> Void
    @Binding var draft: String
    @FocusState private var focused: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var photos: [PhotosPickerItem] = []
    /// The draft's images; the session view owns them, so a refused
    /// message can hand its own back with its text.
    @Binding var attachments: [Attachment]
    @State private var uploading = false
    @State private var sent = 0
    @State private var stops = 0
    /// Small previews of uploaded images, by blob ref, for the draft.
    @State private var previews: [String: UIImage] = [:]
    /// The images of the message sent last, which a refusal gives back.
    @State private var restorable: Set<String> = []
    /// During a turn: reach the model at its next step, or wait for the
    /// turn to end.
    @State private var mode: Command.InputMode = .steer

    var body: some View {
        let running = model.state.isRunning
        VStack(alignment: .leading, spacing: 8) {
            if running, !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                Picker("Send", selection: $mode) {
                    Text("Steer Now").tag(Command.InputMode.steer)
                    Text("After This Turn").tag(Command.InputMode.queue)
                }
                .pickerStyle(.segmented)
                .controlSize(.small)
                .frame(maxWidth: 280)
                .transition(.rise(reduced: reduceMotion))
            }
            if !attachments.isEmpty || uploading {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(attachments, id: \.ref) { a in
                            Thumbnail(image: previews[a.ref]) {
                                attachments.removeAll { $0.ref == a.ref }
                            }
                        }
                        if uploading {
                            ProgressView()
                                .frame(width: 52, height: 52)
                                .background(Theme.fill, in: .rect(cornerRadius: Radius.card))
                        }
                    }
                    .padding(.horizontal, 6)
                    .padding(.top, 6)
                }
                .transition(.rise(reduced: reduceMotion))
            }
            card(running: running)
        }
        .sensoryFeedback(.impact(weight: .light), trigger: sent)
        // stopping is consequential, so it feels heavier than sending.
        .sensoryFeedback(.impact(weight: .heavy), trigger: stops)
        .onChange(of: attachments) { _, now in
            previews = Self.kept(previews, current: now.map(\.ref), restorable: restorable)
        }
        .onChange(of: photos) { _, items in
            guard !items.isEmpty else { return }
            Task { await upload(items) }
        }
    }

    /// At rest, one line: nothing typed, nothing attached, and the field
    /// not in use. It opens when it is.
    private var compact: Bool {
        !focused && draft.isEmpty && attachments.isEmpty && !uploading
    }

    private func card(running: Bool) -> some View {
        ComposerCard(
            placeholder: placeholder(running: running), text: $draft, focused: $focused, lines: 1 ... 6,
            compact: compact
        ) {
            PhotosPicker(
                selection: $photos,
                maxSelectionCount: max(1, 8 - attachments.count),
                matching: .images
            ) {
                Image(systemName: "plus")
                    .font(.system(size: 17, weight: .medium))
                    .frame(width: 44, height: 44)
                    .contentShape(.rect)
            }
            // the accent is send's; attaching is neutral.
            .tint(Theme.inkDim)
            .disabled(uploading || attachments.count >= 8)
            .accessibilityLabel("Attach images")
            // a conversation by voice is another way to use the page,
            // not a way to write this message: it sits with what the
            // message can take, away from the microphone that writes.
            // not while that microphone listens: one way to speak at a
            // time. and not beside a draft: it starts from an empty
            // field, so it steps aside for the words being written.
            if Dictation.shared.owner == nil, draft.isEmpty {
                Button(action: startLive) {
                    Image(systemName: "waveform")
                        .font(.system(size: 17, weight: .medium))
                        .foregroundStyle(Theme.inkDim)
                        .frame(width: 44, height: 44)
                        .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Live Voice")
                .transition(.opacity.combined(with: .scale(scale: 0.8)))
            }
        } speaking: {
            DictationButton(text: $draft) { model.error = $0 }
        } action: {
            if running, draft.isEmpty, attachments.isEmpty {
                ComposerAction(title: "Stop", symbol: "stop.fill", look: .stop) {
                    stops += 1
                    Task { await model.interrupt() }
                }
            } else if !compact {
                // at rest there is nothing to send: no button says so.
                let empty = draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && attachments.isEmpty
                // images still uploading would miss this message.
                ComposerAction(title: "Send", symbol: "arrow.up", look: empty || uploading ? .idle : .ready) {
                    submit(running ? mode : .queue)
                }
            }
        }
    }

    /// The previews worth holding: those of the draft, and those of the
    /// message sent last, which may come back. Every other one is of an
    /// image removed or long sent; decoded, they would add up over a long
    /// session for nothing on screen.
    nonisolated static func kept<Image>(
        _ previews: [String: Image], current: [String], restorable: Set<String>
    ) -> [String: Image] {
        let wanted = restorable.union(current)
        return previews.filter { wanted.contains($0.key) }
    }

    private func placeholder(running: Bool) -> String {
        (Dictation.shared.owner != nil) ? "Listening" : running ? "Steer or queue a message" : "Message"
    }

    private func submit(_ mode: Command.InputMode) {
        let text = draft
        let images = attachments
        draft = ""
        attachments = []
        // a refused send hands these back to the draft, pictures and all.
        restorable = Set(images.map(\.ref))
        sent += 1
        model.send(text, mode: mode, attachments: images)
    }

    private func upload(_ items: [PhotosPickerItem]) async {
        guard !uploading else { return }
        uploading = true
        defer {
            uploading = false
            photos = []
        }
        // the server takes eight images per message, across the draft.
        for (i, item) in items.prefix(max(0, 8 - attachments.count)).enumerated() {
            guard let data = try? await item.loadTransferable(type: Data.self) else { continue }
            let photo = await Self.prepare(data)
            if let a = await model.upload(photo.bytes, mime: photo.mime, name: "photo-\(i + 1)") {
                previews[a.ref] = photo.preview
                attachments.append(a)
            }
        }
    }

    /// A photo ready to upload: its bytes, their type, and a preview.
    struct Photo {
        var bytes: Data
        var mime: String
        var preview: UIImage?
    }

    /// Decoding and encoding a photo takes hundreds of milliseconds, so
    /// it runs off the main actor, where it would freeze the keyboard and
    /// the stream.
    @concurrent nonisolated static func prepare(_ data: Data) async -> Photo {
        let (bytes, mime) = normalize(data)
        return Photo(bytes: bytes, mime: mime, preview: thumbnail(bytes))
    }

    /// A preview at most 156 pixels a side, decoded at that size rather
    /// than decoding the whole image and shrinking it.
    nonisolated static func thumbnail(_ data: Data) -> UIImage? {
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 156,
        ]
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let cgImage = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
        else { return nil }
        return UIImage(cgImage: cgImage)
    }

    /// The server takes PNG, JPEG, or GIF; photos are often HEIC.
    nonisolated static func normalize(_ data: Data) -> (Data, String) {
        if data.starts(with: [0x89, 0x50, 0x4E, 0x47]) {
            return (data, "image/png")
        }
        if data.starts(with: [0xFF, 0xD8]) {
            return (data, "image/jpeg")
        }
        if data.starts(with: [0x47, 0x49, 0x46]) {
            return (data, "image/gif")
        }
        // decode straight to at most 4096 pixels a side, well inside the
        // server's 8192 limit; drawing through UIKit would size in points
        // and triple a photo's pixels on a 3x screen.
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 4096,
        ]
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let cgImage = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
        else { return (data, "application/octet-stream") }
        let resized = UIImage(cgImage: cgImage)
        return (resized.jpegData(compressionQuality: 0.85) ?? data, "image/jpeg")
    }
}

/// A message the server did not acknowledge: retry keeps its input id,
/// so a send that did land is not run twice.
struct UnsentRow: View {
    let item: SessionModel.Outgoing
    /// Editing replaces the draft, so it waits for an empty one: two
    /// drafts never merge.
    let canEdit: Bool
    let retry: () -> Void
    let edit: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: item.rejected ? "exclamationmark.circle.fill" : "questionmark.circle.fill")
                .foregroundStyle(item.rejected ? AnyShapeStyle(Theme.failed) : AnyShapeStyle(Theme.inkDim))
            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .font(.footnote.weight(.semibold))
                Text(summary)
                    .font(.footnote)
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            // only what the server refused can become a new message; one
            // that may have arrived is retried as itself, or left to the
            // session's record to settle.
            if item.rejected {
                Button(action: edit) { Text("Edit").hitTarget() }
                    .buttonStyle(.borderless)
                    .disabled(!canEdit)
            }
            Button(action: retry) { Text("Retry").hitTarget() }
                .buttonStyle(.borderless)
                .fontWeight(.semibold)
        }
        .font(.footnote)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
        .accessibilityElement(children: .contain)
        .accessibilityLabel("\(title): \(summary)")
    }

    private var title: String {
        item.rejected ? "Not sent" : "Delivery unconfirmed"
    }

    /// The message's words, and its images when it has any: an image-only
    /// message is not an empty one.
    private var summary: String {
        let images = item.attachments.count
        let count = images == 0 ? "" : "\(images) image\(images == 1 ? "" : "s")"
        return [item.text, count].filter { !$0.isEmpty }.joined(separator: " · ")
    }
}

/// One image of the draft, with a way to take it out.
struct Thumbnail: View {
    let image: UIImage?
    let remove: () -> Void

    var body: some View {
        Group {
            if let image {
                Image(uiImage: image).resizable().scaledToFill()
            } else {
                Image(systemName: "photo").foregroundStyle(Theme.inkDim)
            }
        }
        .frame(width: 52, height: 52)
        .background(Theme.fill)
        .clipShape(.rect(cornerRadius: Radius.card))
        .overlay(alignment: .topTrailing) {
            Button(action: remove) {
                // the reach grows into the image, not past the strip's
                // edge, where the scroll view would not pass a tap on.
                Label("Remove image", systemImage: "xmark.circle.fill")
                    .labelStyle(.iconOnly)
                    .hitTarget(.topTrailing)
            }
            .font(.body)
            .symbolRenderingMode(.palette)
            .foregroundStyle(.white, .black.opacity(0.6))
            .offset(x: 6, y: -6)
        }
    }
}
