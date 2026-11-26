import EvKit
import SwiftUI

/// A bounded cache of thumbnails for already uploaded GitHub draft photos.
/// The draft owns the attachment URL and can still send it after cache eviction.
actor DraftPhotoPreviewStore {
    static let shared = DraftPhotoPreviewStore(
        directory: URL.cachesDirectory.appending(path: "GitHubDraftPhotoPreviews", directoryHint: .isDirectory)
    )

    private let directory: URL
    private let fileLimit: Int
    private let byteLimit = 16 << 10

    init(directory: URL, fileLimit: Int = 128) {
        self.directory = directory
        self.fileLimit = fileLimit
    }

    func save(_ image: UIImage, for id: String) {
        guard fileLimit > 0, let file = file(for: id),
              let bytes = image.jpegData(compressionQuality: 0.6), bytes.count <= byteLimit
        else { return }
        do {
            let manager = FileManager.default
            try manager.createDirectory(at: directory, withIntermediateDirectories: true)
            let keys: Set<URLResourceKey> = [.isRegularFileKey, .contentModificationDateKey]
            let files = try manager.contentsOfDirectory(at: directory, includingPropertiesForKeys: Array(keys))
            let older = files.compactMap { candidate -> (file: URL, date: Date)? in
                guard candidate.lastPathComponent != file.lastPathComponent, candidate.pathExtension == "jpg",
                      Self.validID(candidate.deletingPathExtension().lastPathComponent),
                      let values = try? candidate.resourceValues(forKeys: keys), values.isRegularFile == true
                else { return nil }
                return (candidate, values.contentModificationDate ?? .distantPast)
            }
            if older.count >= fileLimit {
                let newest = older.sorted {
                    ($0.date, $0.file.lastPathComponent) > ($1.date, $1.file.lastPathComponent)
                }
                for entry in newest.dropFirst(fileLimit - 1) {
                    try manager.removeItem(at: entry.file)
                }
            }
            try bytes.write(to: file, options: .atomic)
        } catch {
            // photo upload already succeeded, so a cache miss must not stop the draft.
        }
    }

    func load(_ id: String) -> UIImage? {
        guard let file = file(for: id),
              let values = try? file.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey]),
              values.isRegularFile == true, let size = values.fileSize, (1 ... byteLimit).contains(size),
              let bytes = try? Data(contentsOf: file), bytes.count <= byteLimit
        else { return nil }
        return Composer.thumbnail(bytes)
    }

    private func file(for id: String) -> URL? {
        guard Self.validID(id) else { return nil }
        return directory.appending(path: "\(id).jpg")
    }

    private static func validID(_ id: String) -> Bool {
        let bytes = id.utf8
        return bytes.count == 32 && bytes.allSatisfy { (48 ... 57).contains($0) || (97 ... 102).contains($0) }
    }
}

struct DraftPhotoTile: View {
    let photo: GitHub.DraftPhoto
    let number: Int
    let remove: () -> Void
    @State private var preview: UIImage?

    var body: some View {
        Thumbnail(image: preview, number: number, identifier: "github-draft-photo-\(photo.id)", remove: remove)
            .task(id: photo.id) {
                let restored = await DraftPhotoPreviewStore.shared.load(photo.id)
                if !Task.isCancelled {
                    preview = restored
                }
            }
    }
}
