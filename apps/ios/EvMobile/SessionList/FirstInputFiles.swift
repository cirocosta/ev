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
        var photoSet: PhotoSet?
        private(set) var unsafePhotoKey = false

        enum CodingKeys: String, CodingKey { case server, session, input, payload, at, pairing, photoSet }

        init(server: URL, session: String, input: FirstInput, at: Date, pairing: String, photoSet: PhotoSet?) {
            self.server = server
            self.session = session
            self.input = input
            self.at = at
            self.pairing = pairing
            self.photoSet = photoSet
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            server = try c.decode(URL.self, forKey: .server)
            session = try c.decode(String.self, forKey: .session)
            input = try c.decodeIfPresent(FirstInput.self, forKey: .payload)
                ?? c.decode(FirstInput.self, forKey: .input)
            at = try c.decode(Date.self, forKey: .at)
            pairing = try c.decode(String.self, forKey: .pairing)
            photoSet = try c.decodeIfPresent(PhotoSet.self, forKey: .photoSet)
            unsafePhotoKey = c.contains(.input) && photoSet?.photos.isEmpty == false
            if c.contains(.payload), photoSet?.photos.isEmpty != false {
                throw DecodingError.dataCorruptedError(forKey: .payload, in: c, debugDescription: "missing photo set")
            }
        }

        func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(server, forKey: .server)
            try c.encode(session, forKey: .session)
            // Old clients cannot mistake a photo-backed record for text-only input.
            try c.encode(input, forKey: photoSet?.photos.isEmpty == false ? .payload : .input)
            try c.encode(at, forKey: .at)
            try c.encode(pairing, forKey: .pairing)
            try c.encodeIfPresent(photoSet, forKey: .photoSet)
        }

        var kept: FirstInputs.Kept {
            FirstInputs.Kept(server: server, session: session, input: input, at: at, pairing: pairing)
        }
    }

    let directory: URL
    /// All app actors share this lock so a sweep cannot remove a payload being written.
    /// The application support directory is owned by this single app process.
    private static let mutation = NSLock()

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
        Self.mutation.withLock { readLocked(ref) }
    }

    private func readLocked(_ ref: SessionRef) -> Record? {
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
        if record.unsafePhotoKey {
            // Upgrade the intermediate manifest before an older client can read it as text-only.
            do {
                try JSONEncoder().encode(record).write(to: manifest(ref), options: .atomic)
            } catch {
                return nil
            }
        }
        return record
    }

    /// Read bytes only when the caller needs the saved payload.
    func materialize(_ record: Record, at ref: SessionRef) -> FirstInputs.Kept? {
        var input = record.input
        if let set = record.photoSet {
            input.photos = []
            for (index, item) in set.photos.enumerated() {
                guard let bytes = verifiedPhoto(ref, set, index) else { return nil }
                input.photos.append(StagedPhoto(bytes: bytes, mime: item.mime))
            }
        }
        return FirstInputs.Kept(
            server: record.server,
            session: record.session,
            input: input,
            at: record.at,
            pairing: record.pairing
        )
    }

    /// Verify without retaining the full collection of photo bytes.
    func isIntact(_ record: Record, at ref: SessionRef) -> Bool {
        guard let set = record.photoSet else { return false }
        return set.photos.indices.allSatisfy { verifiedPhoto(ref, set, $0) != nil }
    }

    private func verifiedPhoto(_ ref: SessionRef, _ set: PhotoSet, _ index: Int) -> Data? {
        let item = set.photos[index]
        guard let data = try? Data(contentsOf: photo(ref, set, index)),
              data.count == item.size, digest(data) == item.digest else { return nil }
        return data
    }

    private func digest(_ data: Data) -> String {
        SHA256.hash(data: data).withUnsafeBytes(Hex.encode)
    }

    /// Write the new payload first. The old manifest stays valid until commit.
    @discardableResult
    func write(
        _ kept: FirstInputs.Kept,
        at ref: SessionRef,
        verified: Bool = false,
        onlyNew: Bool = false
    ) throws -> Record {
        try Self.mutation.withLock { try writeLocked(kept, at: ref, verified: verified, onlyNew: onlyNew) }
    }

    private func writeLocked(
        _ kept: FirstInputs.Kept,
        at ref: SessionRef,
        verified: Bool,
        onlyNew: Bool
    ) throws -> Record {
        let manager = FileManager.default
        try manager.createDirectory(at: directory, withIntermediateDirectories: true)
        if !verified {
            let names = try manager.contentsOfDirectory(atPath: directory.path(percentEncoded: false))
            if names.contains(manifest(ref).lastPathComponent) {
                guard !onlyNew, let existing = readLocked(ref), materialize(existing, at: ref) != nil else {
                    throw EvError(status: 0, code: "first_input_changed", message: "The saved message is unavailable.")
                }
            }
        }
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
            return record
        } catch {
            try? manager.removeItem(at: folder)
            throw error
        }
    }

    /// Preserve the photo set for metadata-only updates; migrate old inline records once.
    func update(_ record: Record, at ref: SessionRef) throws {
        try Self.mutation.withLock {
            if record.photoSet == nil {
                try writeLocked(record.kept, at: ref, verified: true, onlyNew: false)
            } else {
                try save(record, at: ref)
            }
        }
    }

    private func save(_ record: Record, at ref: SessionRef) throws {
        try JSONEncoder().encode(record).write(to: manifest(ref), options: .atomic)
        cleanup(photos(ref), keeping: record.photoSet?.id)
    }

    /// Sweep only the app's photo directories on first use. A failed read
    /// is not evidence of deletion. Skip large legacy inline-photo records.
    func sweepOrphans() {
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
                      let record = try? JSONDecoder().decode(Record.self, from: data),
                      stem(SessionRef(server: record.server, id: record.session)) == key,
                      let set = record.photoSet else { continue }
                cleanup(root, keeping: set.id)
            }
        }
    }

    func remove(_ ref: SessionRef, if matches: (Record) -> Bool) {
        Self.mutation.withLock {
            guard let record = readLocked(ref), matches(record) else { return }
            do {
                try FileManager.default.removeItem(at: manifest(ref))
                cleanup(photos(ref))
            } catch {
                return
            }
        }
    }

    private func cleanup(_ root: URL, keeping id: UUID? = nil) {
        let manager = FileManager.default
        guard let entries = try? manager.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)
        else { return }
        for entry in entries {
            guard let uuid = UUID(uuidString: entry.lastPathComponent), uuid != id else { continue }
            try? manager.removeItem(at: entry)
        }
        if id == nil, (try? manager.contentsOfDirectory(atPath: root.path(percentEncoded: false)).isEmpty) == true {
            try? manager.removeItem(at: root)
        }
    }
}
