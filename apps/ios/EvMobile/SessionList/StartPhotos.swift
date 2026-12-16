import AVFoundation
import EvKit
import PhotosUI
import SwiftUI

/// A photo for a new session's first message (#1568). Blobs belong to a
/// session, so it stays on the phone, prepared, until the session exists:
/// the start uploads it there before the message goes.
struct StartPhoto: Identifiable, Equatable {
    let id = UUID()
    let photo: Composer.Photo
    /// The shared file it came from (#1777), which leaves the inbox only
    /// once the photo is kept by a start or removed.
    var source: URL?

    var staged: StagedPhoto {
        StagedPhoto(bytes: photo.bytes, mime: photo.mime)
    }

    static func == (a: StartPhoto, b: StartPhoto) -> Bool {
        a.id == b.id
    }

    /// The server takes eight images a message.
    static let limit = 8

    /// Uploads a start's photos to the session it made, through the
    /// pairing it was sent on.
    @MainActor static func upload(
        _ staged: [StartPhoto], to session: SessionInfo, after done: Attempt, in model: SessionsModel,
        progress: (String) -> Void
    ) async throws -> [Attachment] {
        guard !staged.isEmpty else { return [] }
        guard let client = done.client(in: model) else { throw StartRefusal(StartPairing.replaced) }
        guard session.id == done.id, !session.incarnation.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            throw StartRefusal("The new session's identity is unavailable. No photos were sent.")
        }
        _ = try await done.requireGuardedServer(on: client, in: model)
        var attachments: [Attachment] = []
        do {
            for (i, item) in staged.enumerated() {
                progress(staged.count == 1 ? "Uploading the photo…" : "Uploading photo \(i + 1) of \(staged.count)…")
                let attachment = try await client.uploadBlob(
                    session.id, expectedIncarnation: session.incarnation,
                    data: item.photo.bytes, mime: item.photo.mime, name: "photo-\(i + 1)"
                )
                guard done.client(in: model) === client else { throw StartRefusal(StartPairing.replaced) }
                attachments.append(attachment)
            }
        } catch {
            let reason = ErrorText(error)?.summary ?? error.localizedDescription
            throw StartRefusal(
                "The session started, but its photos did not upload: \(reason) "
                    + "Your words and photos are still here: Resume to try again."
            )
        }
        return attachments
    }
}

/// A session that finished starting after the page left the screen, with
/// the draft and photos it took, which go once it is opened.
struct WaitingStart {
    let session: Started
    var draft: Draft?
    var photos: [StartPhoto.ID] = []
}

/// The draft's photos, with a way to take each out, and places held for
/// those still being prepared.
struct StartPhotoStrip: View {
    let photos: [StartPhoto]
    let preparing: Int
    let remove: (StartPhoto) -> Void

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(Array(photos.enumerated()), id: \.element.id) { i, item in
                    Thumbnail(image: item.photo.preview, identifier: "start-photo-\(i + 1)") {
                        withAnimation(.snappy) { remove(item) }
                    }
                }
                ForEach(0 ..< preparing, id: \.self) { _ in
                    ProgressView()
                        .frame(width: 52, height: 52)
                        .background(Theme.fill, in: .rect(cornerRadius: Radius.card))
                }
            }
            // room for the remove buttons that reach past each corner.
            .padding(.horizontal, 6)
            .padding(.top, 6)
        }
        .padding(.horizontal, Space.card)
    }
}

/// The new session composer's plus: photos from the library, or one taken
/// now where the device has a camera.
struct StartPhotoMenu: View {
    let room: Int
    let color: Color
    let add: ([() async -> Data?]) -> Void
    let refuse: (String) -> Void
    @State private var picking = false
    @State private var picked: [PhotosPickerItem] = []
    @State private var shooting = false

    var body: some View {
        Menu {
            Button("Photo Library", systemImage: "photo.on.rectangle") { picking = true }
            // a simulator, or a device without one, has no camera to offer.
            if UIImagePickerController.isSourceTypeAvailable(.camera) {
                Button("Take Photo", systemImage: "camera") { Task { await openCamera() } }
            }
        } label: {
            Image(systemName: "plus")
                .font(.system(size: 17, weight: .medium))
                .foregroundStyle(color)
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        .disabled(room == 0)
        .tint(Theme.inkDim)
        .accessibilityLabel("Add Photos")
        .accessibilityIdentifier("start-add-photos")
        .photosPicker(isPresented: $picking, selection: $picked, maxSelectionCount: max(1, room), matching: .images)
        .onChange(of: picked) { _, items in
            guard !items.isEmpty else { return }
            picked = []
            add(items.map { item in { try? await item.loadTransferable(type: Data.self) } })
        }
        .fullScreenCover(isPresented: $shooting) {
            CameraPicker { image in
                shooting = false
                if let image {
                    // encoded off the main actor; `Composer.prepare` then sizes it.
                    add([{ await Task.detached { image.jpegData(compressionQuality: 0.9) }.value }])
                }
            }
            .ignoresSafeArea()
        }
    }

    /// The camera asks once; refused, the page says where to allow it
    /// rather than opening onto a blank picker.
    private func openCamera() async {
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized:
            shooting = true
        case .notDetermined:
            if await AVCaptureDevice.requestAccess(for: .video) {
                shooting = true
            }
        default:
            refuse("ev cannot use the camera. Allow it in Settings › Apps › ev.")
        }
    }
}

/// The system camera, for one photo; nil when cancelled.
private struct CameraPicker: UIViewControllerRepresentable {
    let done: (UIImage?) -> Void

    func makeUIViewController(context: Context) -> UIImagePickerController {
        let picker = UIImagePickerController()
        picker.sourceType = .camera
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_: UIImagePickerController, context _: Context) {}

    func makeCoordinator() -> Coordinator {
        Coordinator(done: done)
    }

    final class Coordinator: NSObject, UIImagePickerControllerDelegate, UINavigationControllerDelegate {
        let done: (UIImage?) -> Void

        init(done: @escaping (UIImage?) -> Void) {
            self.done = done
        }

        func imagePickerController(
            _: UIImagePickerController, didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]
        ) {
            done(info[.originalImage] as? UIImage)
        }

        func imagePickerControllerDidCancel(_: UIImagePickerController) {
            done(nil)
        }
    }
}
