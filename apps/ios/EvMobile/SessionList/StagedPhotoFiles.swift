import CryptoKit
import EvKit
import Foundation

/// Immutable photo sets shared by the pending-start and first-input stores.
struct StagedPhotoFiles {
    struct Photo: Codable, Equatable {
        let mime: String
        let size: Int
        let digest: String
    }

    struct PhotoSet: Codable, Equatable {
        let id: UUID
        let photos: [Photo]
    }

    /// Serializes publication, removal and orphan sweeps across both stores.
    static let mutation = NSLock()

    let directory: URL
    private let readPhoto: @Sendable (URL) throws -> Data

    init(directory: URL, readPhoto: @escaping @Sendable (URL) throws -> Data = { try Data(contentsOf: $0) }) {
        self.directory = directory
        self.readPhoto = readPhoto
    }

    private func stem(_ ref: SessionRef) -> String {
        SHA256.hash(data: Data("\(ref.server.absoluteString)\n\(ref.id)".utf8)).withUnsafeBytes(Hex.encode)
    }

    func manifest(_ ref: SessionRef) -> URL {
        directory.appending(path: stem(ref) + ".json")
    }

    private func photos(_ ref: SessionRef) -> URL {
        directory.appending(path: stem(ref) + ".photos", directoryHint: .isDirectory)
    }

    private func payload(_ ref: SessionRef, _ id: UUID) -> URL {
        photos(ref).appending(path: id.uuidString, directoryHint: .isDirectory)
    }

    private func photo(_ ref: SessionRef, _ set: PhotoSet, _ index: Int) -> URL {
        payload(ref, set.id).appending(path: String(index))
    }

    private func digest(_ data: Data) -> String {
        SHA256.hash(data: data).withUnsafeBytes(Hex.encode)
    }

    /// Check existence and size without reading the payload.
    func sizesMatch(_ set: PhotoSet, at ref: SessionRef) -> Bool {
        set.photos.enumerated().allSatisfy { index, item in
            guard item.size >= 0,
                  let values = try? photo(ref, set, index).resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
            else { return false }
            return values.isRegularFile == true && values.fileSize == item.size
        }
    }

    private func verified(_ set: PhotoSet, at ref: SessionRef, index: Int) -> Data? {
        let item = set.photos[index]
        guard let data = try? readPhoto(photo(ref, set, index)),
              data.count == item.size, digest(data) == item.digest else { return nil }
        return data
    }

    func load(_ set: PhotoSet, at ref: SessionRef) -> [StagedPhoto]? {
        var result: [StagedPhoto] = []
        for (index, item) in set.photos.enumerated() {
            guard let data = verified(set, at: ref, index: index) else { return nil }
            result.append(StagedPhoto(bytes: data, mime: item.mime))
        }
        return result
    }

    /// Verify one payload at a time without retaining the whole set.
    func isIntact(_ set: PhotoSet, at ref: SessionRef) -> Bool {
        set.photos.indices.allSatisfy { verified(set, at: ref, index: $0) != nil }
    }

    /// Caller holds `mutation`; publish bytes before atomically committing the manifest.
    func publish<T>(_ items: [StagedPhoto], at ref: SessionRef, commit: (PhotoSet) throws -> T) throws -> T {
        let manager = FileManager.default
        try manager.createDirectory(at: directory, withIntermediateDirectories: true)
        let set = PhotoSet(id: UUID(), photos: items.map {
            Photo(mime: $0.mime, size: $0.bytes.count, digest: digest($0.bytes))
        })
        let folder = payload(ref, set.id)
        do {
            if !items.isEmpty {
                try manager.createDirectory(at: folder, withIntermediateDirectories: true)
                for (index, item) in items.enumerated() {
                    try item.bytes.write(to: photo(ref, set, index), options: .atomic)
                }
            }
            let result = try commit(set)
            retain(set.id, at: ref)
            return result
        } catch {
            try? manager.removeItem(at: folder)
            throw error
        }
    }

    /// Caller holds `mutation` and has committed a manifest using this set.
    func retain(_ id: UUID, at ref: SessionRef) {
        cleanup(photos(ref), keeping: id)
    }

    /// Caller holds `mutation` and has removed the manifest.
    func cleanup(_ ref: SessionRef) {
        cleanup(photos(ref))
    }

    /// Locks internally; `active` decodes a complete store-specific manifest.
    func sweepOrphans(_ active: (Data) -> (SessionRef, UUID)?) {
        Self.mutation.withLock {
            guard let names = try? FileManager.default
                .contentsOfDirectory(atPath: directory.path(percentEncoded: false))
            else { return }
            let present = Set(names.map { $0.lowercased() })
            for name in names where name.hasSuffix(".photos") {
                let key = String(name.dropLast(".photos".count))
                let root = directory.appending(path: name)
                guard key.utf8.count == 64, key.allSatisfy(\.isHexDigit),
                      let values = try? root.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey]),
                      values.isDirectory == true, values.isSymbolicLink == false else { continue }
                let filename = key.lowercased() + ".json"
                guard present.contains(filename) else {
                    cleanup(root)
                    continue
                }
                let url = directory.appending(path: filename)
                guard let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize,
                      size <= 1024 * 1024, let data = try? Data(contentsOf: url),
                      let (ref, id) = active(data), stem(ref) == key else { continue }
                cleanup(root, keeping: id)
            }
        }
    }

    private func cleanup(_ root: URL, keeping id: UUID? = nil) {
        let manager = FileManager.default
        guard let entries = try? manager.contentsOfDirectory(at: root, includingPropertiesForKeys: nil) else { return }
        for entry in entries {
            guard let uuid = UUID(uuidString: entry.lastPathComponent), uuid != id else { continue }
            try? manager.removeItem(at: entry)
        }
        if id == nil, (try? manager.contentsOfDirectory(atPath: root.path(percentEncoded: false)).isEmpty) == true {
            try? manager.removeItem(at: root)
        }
    }
}
