import CryptoKit
import EvKit
import Foundation

/// A manifest and its immutable photo payloads, scoped to one session.
struct FirstInputFiles {
    struct Photo: Codable {
        let mime: String
        let size: Int
        let digest: String
    }

    struct PhotoSet: Codable {
        let id: UUID
        let photos: [Photo]
    }

    struct Record: Codable {
        var server: URL
        var session: String
        var input: FirstInput
        var at: Date
        var pairing: String
        /// Absent on legacy records whose photos are inline.
        var photoSet: PhotoSet?

        var kept: FirstInputs.Kept {
            FirstInputs.Kept(server: server, session: session, input: input, at: at, pairing: pairing)
        }
    }

    let directory: URL

    private func stem(_ ref: SessionRef) -> String {
        let digest = SHA256.hash(data: Data("\(ref.server.absoluteString)\n\(ref.id)".utf8))
        return digest.withUnsafeBytes(Hex.encode)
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

    /// Check existence and size without reading photo bytes on receipt paths.
    func read(_ ref: SessionRef) -> Record? {
        guard let data = try? Data(contentsOf: manifest(ref)),
              let record = try? JSONDecoder().decode(Record.self, from: data),
              record.server == ref.server, record.session == ref.id else { return nil }
        if let set = record.photoSet {
            guard record.input.photos.isEmpty else { return nil }
            for (index, item) in set.photos.enumerated() {
                guard item.size >= 0,
                      let values = try? photo(ref, set, index).resourceValues(forKeys: [
                          .isRegularFileKey,
                          .fileSizeKey,
                      ]),
                      values.isRegularFile == true, values.fileSize == item.size else { return nil }
            }
        }
        return record
    }

    /// Read bytes only when the caller needs the saved payload.
    func materialize(_ record: Record, at ref: SessionRef) -> FirstInputs.Kept? {
        var kept = record.kept
        if let set = record.photoSet {
            var result: [StagedPhoto] = []
            for (index, item) in set.photos.enumerated() {
                guard let bytes = try? Data(contentsOf: photo(ref, set, index)),
                      bytes.count == item.size, digest(bytes) == item.digest else { return nil }
                result.append(StagedPhoto(bytes: bytes, mime: item.mime))
            }
            kept = FirstInputs.Kept(
                server: kept.server,
                session: kept.session,
                input: withPhotos(kept.input, result),
                at: kept.at,
                pairing: kept.pairing
            )
        }
        return kept
    }

    private func withPhotos(_ input: FirstInput, _ photos: [StagedPhoto]) -> FirstInput {
        var input = input
        input.photos = photos
        return input
    }

    private func digest(_ data: Data) -> String {
        SHA256.hash(data: data).withUnsafeBytes(Hex.encode)
    }

    /// Write the new payload first. The old manifest stays valid until commit.
    func write(_ kept: FirstInputs.Kept, at ref: SessionRef) throws {
        let manager = FileManager.default
        if manager.fileExists(atPath: manifest(ref).path(percentEncoded: false)) {
            guard let existing = read(ref), materialize(existing, at: ref) != nil else {
                throw EvError(status: 0, code: "first_input_changed", message: "The saved message is unavailable.")
            }
        }
        try manager.createDirectory(at: directory, withIntermediateDirectories: true)
        let set = PhotoSet(id: UUID(), photos: kept.input.photos.map {
            Photo(mime: $0.mime, size: $0.bytes.count, digest: digest($0.bytes))
        })
        let folder = payload(ref, set.id)
        do {
            if !set.photos.isEmpty {
                try manager.createDirectory(at: folder, withIntermediateDirectories: true)
                for (index, item) in kept.input.photos.enumerated() {
                    try item.bytes.write(to: photo(ref, set, index), options: .atomic)
                }
            }
            var input = kept.input
            input.photos = []
            let record = Record(
                server: kept.server,
                session: kept.session,
                input: input,
                at: kept.at,
                pairing: kept.pairing,
                photoSet: set
            )
            try save(record, at: ref)
        } catch {
            try? manager.removeItem(at: folder)
            throw error
        }
    }

    /// Preserve the photo set for metadata-only updates; migrate old inline records once.
    func update(_ record: Record, at ref: SessionRef) throws {
        if record.photoSet == nil {
            try write(record.kept, at: ref)
        } else {
            try save(record, at: ref)
        }
    }

    private func save(_ record: Record, at ref: SessionRef) throws {
        try JSONEncoder().encode(record).write(to: manifest(ref), options: .atomic)
        cleanup(ref, keeping: record.photoSet?.id)
    }

    func cleanup(_ ref: SessionRef, keeping id: UUID? = nil) {
        let root = photos(ref)
        guard let names = try? FileManager.default.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)
        else { return }
        for name in names where name.lastPathComponent != id?.uuidString {
            try? FileManager.default.removeItem(at: name)
        }
        if id == nil { try? FileManager.default.removeItem(at: root) }
    }
}
