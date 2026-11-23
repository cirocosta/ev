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
    @State private var picking = false
    /// What the words being written are for, when not a message.
    @State private var aim: Aim?

    enum Aim {
        case goal
    }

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
            if aim == .goal || model.state.planning {
                purpose
                    .transition(.rise(reduced: reduceMotion))
            }
            card(running: running)
        }
        .animation(Motion.toggle(reduceMotion), value: aim)
        .animation(Motion.toggle(reduceMotion), value: model.state.planning)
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

    /// The plus: what a message or the page can take.
    private var adding: some View {
        // one way in to everything a message or the page can take:
        // pictures now, a conversation by voice, and what comes later.
        // the card stays a field and a microphone.
        Menu {
            Button("Photos", systemImage: "photo.on.rectangle") { picking = true }
                .disabled(uploading || attachments.count >= 8)
            // a conversation by voice starts from an empty field, and
            // not while the other microphone listens.
            Button("Live Voice", systemImage: "waveform", action: startLive)
                .disabled(Dictation.shared.owner != nil || !draft.isEmpty)
            Divider()
            // what is written next is not a message but what the
            // session works toward, turn after turn, until it is done.
            Button("Goal", systemImage: "flag") {
                aim = .goal
                focused = true
            }
            .disabled(model.state.goal.map { $0.status != .done } ?? false)
            // the model drafts a plan and changes nothing until asked.
            Toggle("Plan Mode", systemImage: "list.bullet.clipboard", isOn: Binding(
                get: { model.state.planning },
                set: { on in Task { await model.plan(on) } }
            ))
        } label: {
            Image(systemName: "plus")
                .font(.system(size: 17, weight: .medium))
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        // the accent is send's; this is neutral.
        .tint(Theme.inkDim)
        .accessibilityLabel("Add")
        .photosPicker(
            isPresented: $picking, selection: $photos,
            maxSelectionCount: max(1, 8 - attachments.count), matching: .images
        )
    }

    /// What the next words are for, when not an ordinary message: said in a
    /// line above the field, with the way back.
    private var purpose: some View {
        let goal = aim == .goal
        return HStack(spacing: Space.item) {
            Image(systemName: goal ? "flag" : "list.bullet.clipboard")
                .font(.caption.weight(.semibold))
                .foregroundStyle(.tint)
            Text(goal ? "Goal: it keeps working until this is done" : "Plan mode: it drafts a plan and changes nothing")
                .font(.meta)
                .foregroundStyle(Theme.inkDim)
                .lineLimit(1)
                .minimumScaleFactor(0.85)
            Spacer(minLength: 0)
            Button {
                if goal {
                    aim = nil
                } else {
                    Task { await model.plan(false) }
                }
            } label: {
                Text(goal ? "Cancel" : "Turn Off")
            }
            .font(.meta.weight(.semibold))
            .buttonStyle(.borderless)
            // small words, a full finger's target: it reaches past the
            // line without moving what is around it.
            .padding(.vertical, 15)
            .padding(.leading, Space.item)
            .contentShape(.rect)
            .padding(.vertical, -15)
        }
        .padding(.horizontal, Space.card)
    }

    /// At rest, one line: nothing typed, nothing attached, and the field
    /// not in use. It opens when it is.
    private var compact: Bool {
        !focused && draft.isEmpty && attachments.isEmpty && !uploading && aim == nil
    }

    private func card(running: Bool) -> some View {
        ComposerCard(
            placeholder: placeholder(running: running), text: $draft, focused: $focused, lines: 1 ... 6,
            compact: compact
        ) {
            adding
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
                ComposerAction(
                    title: aim == .goal ? "Set Goal" : "Send", symbol: aim == .goal ? "flag.fill" : "arrow.up",
                    look: empty || uploading ? .idle : .ready
                ) {
                    if aim == .goal {
                        setGoal()
                    } else {
                        submit(running ? mode : .queue)
                    }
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
        if Dictation.shared.owner != nil {
            return "Listening"
        }
        if aim == .goal {
            return "What should it work toward?"
        }
        if model.state.planning {
            return "What should it plan?"
        }
        return running ? "Steer or queue a message" : "Message"
    }

    /// The words become the session's goal. They stay in the field if the
    /// server refuses, with its reason shown.
    private func setGoal() {
        let objective = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !objective.isEmpty else { return }
        sent += 1
        Task {
            if await model.goal(.setGoal(id: EvID.make(), objective: objective)) {
                draft = ""
                aim = nil
            }
        }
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
            let photo: Photo
            do {
                photo = try await Self.prepare(data)
            } catch {
                // one the server would refuse: nothing was uploaded for
                // it and no preview made. the rest still go.
                model.error = error.localizedDescription
                continue
            }
            if let a = await model.upload(photo.bytes, mime: photo.mime, name: "photo-\(i + 1)") {
                previews[a.ref] = photo.preview
                attachments.append(a)
            }
        }
    }
}

/// A picked photo, made ready to upload.
extension Composer {
    /// A photo ready to upload: its bytes, their type, and a preview.
    struct Photo {
        var bytes: Data
        var mime: String
        var preview: UIImage?
    }

    /// Why a picked image is not sent, in words for the person.
    struct Unsendable: LocalizedError {
        var errorDescription: String?
    }

    /// Decoding and encoding a photo takes hundreds of milliseconds, so
    /// it runs off the main actor, where it would freeze the keyboard and
    /// the stream. An image the server would refuse throws here, before
    /// a preview is made of it.
    @concurrent nonisolated static func prepare(_ data: Data) async throws -> Photo {
        let (bytes, mime) = try normalize(data)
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

    /// The server takes PNG, JPEG, or GIF, up to a size; photos are often
    /// HEIC. One it takes goes byte for byte. A still image it would not
    /// take, for its format or its size, is decoded smaller and encoded
    /// as a JPEG, and checked again. A GIF too large is refused: made
    /// smaller it would stop moving.
    nonisolated static func normalize(_ data: Data) throws -> (Data, String) {
        switch Attachable.plan(for: data) {
        case let .original(mime): return (data, mime)
        case let .refuse(reason): throw Unsendable(errorDescription: reason)
        case .shrink: break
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
        else { throw Unsendable(errorDescription: "This image could not be read as a PNG, JPEG, or GIF.") }
        guard let jpeg = UIImage(cgImage: cgImage).jpegData(compressionQuality: 0.85), Attachable.fits(jpeg) else {
            throw Unsendable(errorDescription: "This image \(Attachable.tooLarge)")
        }
        return (jpeg, "image/jpeg")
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
