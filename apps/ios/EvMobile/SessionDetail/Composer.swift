import EvKit
import ImageIO
import PhotosUI
import SwiftUI

struct Composer: View {
    let model: SessionModel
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
    /// During a turn: reach the model at its next step, or wait for the
    /// turn to end.
    @State private var mode: Command.InputMode = .steer
    @State private var dictation = Dictation()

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
                                .background(Theme.fill, in: .rect(cornerRadius: 10))
                        }
                    }
                    .padding(.horizontal, 6)
                    .padding(.top, 6)
                }
                .transition(.rise(reduced: reduceMotion))
            }
            GlassEffectContainer(spacing: 10) {
                HStack(alignment: .bottom, spacing: 10) {
                    PhotosPicker(
                        selection: $photos,
                        maxSelectionCount: max(1, 8 - attachments.count),
                        matching: .images
                    ) {
                        Image(systemName: "plus")
                            .font(.system(size: 17, weight: .semibold))
                            .frame(width: 44, height: 44)
                    }
                    // the accent is send's; attaching is neutral.
                    .tint(.primary)
                    .glassEffect(.regular.interactive(), in: .circle)
                    .disabled(uploading || attachments.count >= 8)
                    .accessibilityLabel("Attach images")

                    TextField(placeholder(running: running), text: $draft, axis: .vertical)
                        .lineLimit(1 ... 6)
                        .focused($focused)
                        .accessibilityIdentifier("composer")
                        .padding(.leading, 16)
                        // room for the microphone, which stays in the field: what is
                        // said is added to what is typed.
                        .padding(.trailing, 44)
                        .padding(.vertical, 12)
                        .frame(minHeight: 44)
                        .overlay(alignment: .bottomTrailing) {
                            DictationButton(dictation: dictation, text: $draft)
                        }
                        .glassEffect(.regular, in: .rect(cornerRadius: 22))

                    if running, draft.isEmpty, attachments.isEmpty {
                        Button {
                            stops += 1
                            Task { await model.interrupt() }
                        } label: {
                            Image(systemName: "stop.fill")
                                .font(Theme.circleGlyph)
                                .foregroundStyle(Theme.onAccent)
                                .frame(width: 44, height: 44)
                        }
                        .glassEffect(.regular.tint(Theme.failed).interactive(), in: .circle)
                        .accessibilityLabel("Stop")
                        .transition(.grow(reduced: reduceMotion))
                    } else {
                        sendButton(running: running)
                            .transition(.grow(reduced: reduceMotion))
                    }
                }
            }
            .animation(.snappy, value: running)
            .animation(.snappy, value: draft.isEmpty)
        }
        .sensoryFeedback(.impact(weight: .light), trigger: sent)
        // stopping is consequential, so it feels heavier than sending.
        .sensoryFeedback(.impact(weight: .heavy), trigger: stops)
        .onChange(of: dictation.problem) { _, problem in
            if let problem {
                model.error = problem
            }
        }
        .onDisappear { dictation.stop() }
        .onChange(of: photos) { _, items in
            guard !items.isEmpty else { return }
            Task { await upload(items) }
        }
    }

    private func placeholder(running: Bool) -> String {
        dictation.listening ? "Listening" : running ? "Steer or queue a message" : "Message"
    }

    @ViewBuilder
    private func sendButton(running: Bool) -> some View {
        // ink that holds 3:1 on the accent in both appearances; white on
        // the dark mode amber does not.
        let label = Image(systemName: "arrow.up")
            .font(Theme.circleGlyph)
            .frame(width: 44, height: 44)
        if running {
            Button { submit(mode) } label: { label.foregroundStyle(Theme.onAccent) }
                .glassEffect(.regular.tint(.accentColor).interactive(), in: .circle)
                // images still uploading would miss this message.
                .disabled(uploading)
                .accessibilityLabel("Send")
        } else {
            let empty = draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && attachments.isEmpty
            // with nothing to send it is plain glass with a faint arrow, as
            // the home page's start is: the accent appears with the message.
            Button { submit(.queue) } label: {
                label.foregroundStyle(empty ? AnyShapeStyle(.tertiary) : AnyShapeStyle(Theme.onAccent))
            }
            .glassEffect(empty ? .regular : .regular.tint(.accentColor).interactive(), in: .circle)
            .disabled(empty || uploading)
            .accessibilityLabel("Send")
        }
    }

    private func submit(_ mode: Command.InputMode) {
        let text = draft
        let images = attachments
        draft = ""
        attachments = []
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
                .foregroundStyle(item.rejected ? AnyShapeStyle(Theme.failed) : AnyShapeStyle(.secondary))
            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .font(.footnote.weight(.semibold))
                Text(summary)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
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
        .glassEffect(.regular, in: .rect(cornerRadius: 18))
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
                Image(systemName: "photo").foregroundStyle(.secondary)
            }
        }
        .frame(width: 52, height: 52)
        .background(Theme.fill)
        .clipShape(.rect(cornerRadius: 10))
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
