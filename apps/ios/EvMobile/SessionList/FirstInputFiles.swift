import EvKit
import Foundation

/// A manifest and its immutable photo payloads, scoped to one session.
struct FirstInputFiles {
    typealias Photo = StagedPhotoFiles.Photo
    typealias PhotoSet = StagedPhotoFiles.PhotoSet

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
    private let photos: StagedPhotoFiles

    init(directory: URL, readPhoto: @escaping @Sendable (URL) throws -> Data = { try Data(contentsOf: $0) }) {
        self.directory = directory
        photos = StagedPhotoFiles(directory: directory, readPhoto: readPhoto)
    }

    func manifest(_ ref: SessionRef) -> URL {
        photos.manifest(ref)
    }

    /// Check existence and size without reading photo bytes on receipt paths.
    func read(_ ref: SessionRef) -> Record? {
        StagedPhotoFiles.mutation.withLock { readLocked(ref) }
    }

    private func readLocked(_ ref: SessionRef) -> Record? {
        guard let data = try? Data(contentsOf: manifest(ref)),
              let record = try? JSONDecoder().decode(Record.self, from: data),
              record.server == ref.server, record.session == ref.id else { return nil }
        if let set = record.photoSet {
            guard record.input.photos.isEmpty, photos.sizesMatch(set, at: ref) else { return nil }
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
            guard let loaded = photos.load(set, at: ref) else { return nil }
            input.photos = loaded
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
        return photos.isIntact(set, at: ref)
    }

    /// Write the new payload first. The old manifest stays valid until commit.
    @discardableResult
    func write(
        _ kept: FirstInputs.Kept,
        at ref: SessionRef,
        verified: Bool = false,
        onlyNew: Bool = false
    ) throws -> Record {
        try StagedPhotoFiles.mutation.withLock { try writeLocked(kept, at: ref, verified: verified, onlyNew: onlyNew) }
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
        return try photos.publish(kept.input.photos, at: ref) { set in
            var input = kept.input
            input.photos = []
            let record = Record(
                server: kept.server, session: kept.session, input: input,
                at: kept.at, pairing: kept.pairing, photoSet: set
            )
            try save(record, at: ref)
            return record
        }
    }

    /// Preserve the photo set for metadata-only updates; migrate old inline records once.
    func update(_ record: Record, at ref: SessionRef) throws {
        try StagedPhotoFiles.mutation.withLock {
            if record.photoSet == nil {
                _ = try writeLocked(record.kept, at: ref, verified: true, onlyNew: false)
            } else {
                try save(record, at: ref)
                if let set = record.photoSet {
                    photos.retain(set.id, at: ref)
                }
            }
        }
    }

    private func save(_ record: Record, at ref: SessionRef) throws {
        try JSONEncoder().encode(record).write(to: manifest(ref), options: .atomic)
    }

    /// Sweep only the app's photo directories on first use. A failed read
    /// is not evidence of deletion. Skip large legacy inline-photo records.
    func sweepOrphans() {
        photos.sweepOrphans { data in
            guard let record = try? JSONDecoder().decode(Record.self, from: data),
                  let set = record.photoSet else { return nil }
            return (SessionRef(server: record.server, id: record.session), set.id)
        }
    }

    func remove(_ ref: SessionRef, if matches: (Record) -> Bool) {
        StagedPhotoFiles.mutation.withLock {
            guard let record = readLocked(ref), matches(record) else { return }
            do {
                try FileManager.default.removeItem(at: manifest(ref))
                photos.cleanup(ref)
            } catch {
                return
            }
        }
    }
}
