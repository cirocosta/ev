import CryptoKit
import EvKit
import Foundation
import UIKit

/// A start with photos, kept on disk from before its create request
/// until its first message is kept by `FirstInputs` (#1568). The app may
/// end while the request is out, when nobody knows whether the server
/// made the session: after a relaunch the New Session page offers to
/// resume this same attempt, by its id on its own server, which makes
/// the session or finds the one already made. The photos are never
/// lost to a relaunch.
struct PendingStart: Codable, Equatable {
    let server: URL
    /// The pairing it was sent on (`Endpoint.pairing`): the same
    /// address paired again is another owner, and is never offered it.
    let pairing: String
    /// The attempt's id, which is the session's.
    let session: String
    /// The id its first message goes under, whichever way it is handed
    /// off: the server admits it once.
    let firstInput: String
    let text: String
    let mode: String?
    var photos: [StagedPhoto]
    /// Each photo's shared file in the inbox (`ShareInbox.name(of:)`),
    /// so a start kept after a relaunch can still acknowledge it.
    let sources: [String?]
    /// Empty for a folder of its own.
    let repositories: [EvClient.Repository]
    let issues: [EvClient.GitHubIssueInput]
    let project: String?
    let projectID: String?
    /// Nil also for a start kept before there were labels.
    let labels: [SessionLabel]?
    let settings: StartSettings
    let permissions: String?
    let at: Date

    init?(_ attempt: Attempt, inbox: ShareInbox? = nil, now: Date = .now) {
        guard let settings = attempt.settings, let pairing = attempt.pairing, !attempt.photos.isEmpty else {
            return nil
        }
        server = attempt.machine
        self.pairing = pairing.pairing
        session = attempt.id
        firstInput = attempt.firstInput
        sources = attempt.photos.map { $0.source.flatMap { inbox?.name(of: $0) } }
        issues = attempt.issues
        text = attempt.prompt?.text ?? ""
        mode = attempt.prompt?.mode?.rawValue
        photos = attempt.photos.map(\.staged)
        repositories = attempt.place.chosen
        project = attempt.project
        projectID = attempt.projectID
        labels = attempt.labels
        self.settings = settings
        permissions = attempt.permissions
        at = now
    }

    /// The same attempt again, uncertain: a try sends the same id and
    /// request, so the server makes the session at most once. Nil on
    /// another pairing than the one it was sent on.
    func attempt(pairing endpoint: Endpoint, previews: [UIImage?] = [], inbox: ShareInbox? = nil) -> Attempt? {
        guard endpoint.pairing == pairing else { return nil }
        let place: Workplace = repositories.isEmpty ? .ownFolder : .repositories(repositories)
        // The restored page shows the labels sent to this machine.
        var attempt = Attempt(
            machine: server, id: session, place: place, project: project,
            chosenLabelIDs: Set((labels ?? []).map(\.id)), labels: labels
        )
        attempt.firstInput = firstInput
        attempt.issues = issues
        attempt.settings = settings
        attempt.projectID = projectID
        attempt.permissions = permissions
        // revision -1: never the page's draft, which stays as typed.
        attempt.prompt = Draft(text: text, revision: -1, mode: mode.flatMap(Draft.Mode.init(rawValue:)))
        attempt.photos = photos.enumerated().map { i, photo in
            let preview = previews.indices.contains(i) ? previews[i] : nil
            let source = sources.indices.contains(i) ? sources[i].flatMap { inbox?.file(named: $0) } : nil
            let prepared = Composer.Photo(bytes: photo.bytes, mime: photo.mime, preview: preview)
            return StartPhoto(photo: prepared, source: source)
        }
        attempt.uncertain = true
        attempt.restored = true
        attempt.pairing = endpoint
        return attempt
    }
}

/// Which words and photos a resumed start sends (#1568). A start whose
/// create reply was lost, or whose photos did not upload, keeps the
/// session id it was sent under; but the draft may have changed since.
/// While the two differ, nothing goes until the person chooses: the
/// saved message, or the draft as it is now, under the same id.
enum ResumePayload {
    static func differs(_ attempt: Attempt, draft: Draft, photos: [StartPhoto]) -> Bool {
        attempt.prompt?.revision != draft.revision || attempt.photos.map(\.id) != photos.map(\.id)
    }

    /// The draft becomes the message the attempt sends; its id, place
    /// and settings stay.
    static func useDraft(_ attempt: inout Attempt, draft: Draft, photos: [StartPhoto]) {
        attempt.prompt = draft
        attempt.photos = photos
    }
}

/// Publish photo bytes before the small record that makes a start recoverable.
actor PendingStarts {
    static let shared = PendingStarts(directory: URL.applicationSupportDirectory.appending(path: "pending-starts"))

    #if DEBUG
        /// Where a test stops a photo start, to end the app there:
        /// `create`, before its request; `upload`, after the session
        /// exists and before its photos go up.
        static let hold = ProcessInfo.processInfo.environment["EV_START_HOLD"]
    #endif

    private let files: StagedPhotoFiles
    private var swept = false
    private var directory: URL {
        files.directory
    }

    private let removeRecord: @Sendable (URL) throws -> Void
    /// Where the starts' shared photos are.
    nonisolated let inbox: ShareInbox?

    init(
        directory: URL, inbox: ShareInbox? = ShareInbox(),
        removeRecord: @escaping @Sendable (URL) throws -> Void = { try FileManager.default.removeItem(at: $0) },
        readPhoto: @escaping @Sendable (URL) throws -> Data = { try Data(contentsOf: $0) }
    ) {
        files = StagedPhotoFiles(directory: directory, readPhoto: readPhoto)
        self.inbox = inbox
        self.removeRecord = removeRecord
    }

    /// The envelope prevents an older app from opening a start without its photos.
    private struct Manifest: Codable {
        let payload: PendingStart
        let photoSet: StagedPhotoFiles.PhotoSet
    }

    func save(_ start: PendingStart) throws {
        let ref = SessionRef(server: start.server, id: start.session)
        try StagedPhotoFiles.mutation.withLock {
            // A receipt belongs to the previous record at this key.
            guard try readIfPresent(receipt(start.server, start.session)) == nil else {
                throw CocoaError(.fileWriteFileExists)
            }
            try files.publish(start.photos, at: ref) { set in
                var metadata = start
                metadata.photos = []
                let record = Manifest(payload: metadata, photoSet: set)
                try JSONEncoder().encode(record).write(to: files.manifest(ref), options: .atomic)
            }
        }
    }

    private func candidates() -> [Head] {
        if !swept {
            swept = true
            files.sweepOrphans { data in
                guard let record = try? JSONDecoder().decode(Manifest.self, from: data),
                      record.payload.photos.isEmpty, !record.photoSet.photos.isEmpty else { return nil }
                return (SessionRef(server: record.payload.server, id: record.payload.session), record.photoSet.id)
            }
        }
        let names = (try? FileManager.default.contentsOfDirectory(atPath: directory.path(percentEncoded: false))) ?? []
        let retired = Set(names.filter { $0.hasSuffix(Self.receipt) }.map { $0.dropLast(Self.receipt.count) })
        return names.compactMap { name -> Head? in
            guard name.hasSuffix(Self.record), !retired.contains(name.dropLast(Self.record.count)),
                  let data = try? Data(contentsOf: directory.appending(path: name)),
                  let head = try? Head.read(data),
                  files.manifest(head.ref).lastPathComponent == name else { return nil }
            return head
        }.sorted { ($0.at, $0.session) < ($1.at, $1.session) }
    }

    private func load(_ head: Head) -> PendingStart? {
        guard let data = try? Data(contentsOf: files.manifest(head.ref)),
              Head.digest(data) == head.fingerprint, isUnretired(head.server, head.session) else { return nil }
        let decoder = JSONDecoder()
        guard let record = try? decoder.decode(Manifest.self, from: data) else {
            // Older versions saved photos inline. Decode them only if this start was selected.
            return try? decoder.decode(PendingStart.self, from: data)
        }
        var start = record.payload
        guard start.photos.isEmpty, !record.photoSet.photos.isEmpty,
              let photos = files.load(record.photoSet, at: head.ref) else { return nil }
        start.photos = photos
        return start
    }

    func all() -> [PendingStart] {
        candidates().compactMap(load)
    }

    private func isUnretired(_ server: URL, _ session: String) -> Bool {
        do { return try readIfPresent(receipt(server, session)) == nil } catch { return false }
    }

    struct Offer {
        let start: PendingStart
        let endpoint: Endpoint
        fileprivate let fingerprint: String
    }

    func isCurrent(_ offer: Offer) -> Bool {
        let start = offer.start
        return isUnretired(start.server, start.session)
            && (try? head(start.server, start.session))?.fingerprint == offer.fingerprint
    }

    /// The first message `input` of the session reached the server, or
    /// the person discarded it: the start that handed it off is done.
    /// False when the start could not be retired: the caller keeps its
    /// own record of the input, or the two would disagree after a
    /// relaunch and the start be offered again (#1893).
    func settle(server: URL, session: String, input: String) -> Bool {
        do {
            guard let head = try head(server, session), head.firstInput == input else { return true }
            return retire(head) != nil
        } catch { return false }
    }

    /// What a start's retirement keeps until its shared photos are safe
    /// (#1893): which start it was and the photos' names in the inbox. It
    /// is small, and once written it is what says the start is retired:
    /// the start with its photo bytes is never written again.
    struct Retired: Codable, Equatable {
        let server: URL
        let session: String
        var sources: [String]
        var firstInput: String?
        var fingerprint: String?
    }

    /// The start's first message was handed off, and its shared photos
    /// are safe elsewhere. A small receipt is written first, which makes
    /// the retirement authoritative: the start is never offered for its
    /// input again. Then the start's record goes, and the photos are
    /// marked in the inbox, which hides them across launches; the receipt
    /// goes once every photo is marked (#1893). Gives the photos' files,
    /// for a caller that also unlinks them; nil when the receipt could
    /// not be written, and the start is left as it was.
    @discardableResult
    func retire(server: URL, session: String, input: String? = nil, pairing: String? = nil) -> [URL]? {
        do {
            guard let head = try head(server, session) else { return [] }
            guard input == nil || head.firstInput == input,
                  pairing == nil || head.pairing == pairing else { return nil }
            return retire(head)
        } catch { return nil }
    }

    private func retireHandoff(_ candidate: Head) -> Bool {
        guard let current = try? head(candidate.server, candidate.session),
              current.fingerprint == candidate.fingerprint else { return false }
        return retire(current) != nil
    }

    private func retire(_ head: Head) -> [URL]? {
        let retired: Retired
        do {
            if let data = try readIfPresent(receipt(head.server, head.session)) {
                let existing = try JSONDecoder().decode(Retired.self, from: data)
                guard existing.server == head.server, existing.session == head.session,
                      existing.firstInput == head.firstInput,
                      existing.fingerprint == head.fingerprint else { return nil }
                retired = existing
            } else {
                retired = Retired(
                    server: head.server, session: head.session, sources: head.sources.compactMap(\.self),
                    firstInput: head.firstInput, fingerprint: head.fingerprint
                )
                try write(retired)
            }
        } catch { return nil }
        // The actor has not suspended since reading this head.
        return finish(retired, recordGone: removeVerified(head.server, head.session))
    }

    /// Remove only a record already verified by this actor, and check that it went.
    private func removeVerified(_ server: URL, _ session: String) -> Bool {
        do {
            return try StagedPhotoFiles.mutation.withLock {
                try removeRecord(file(server, session))
                guard try recordIsAbsent(server, session) else { return false }
                files.cleanup(SessionRef(server: server, id: session))
                return true
            }
        } catch { return false }
    }

    /// Keep the receipt until the old record is confirmed gone and all shares are marked.
    private func finish(_ retired: Retired, recordGone: Bool) -> [URL] {
        let files: [URL]
        let unmarked: [String]
        if let inbox {
            files = retired.sources.map(inbox.file(named:))
            unmarked = inbox.mark(files).compactMap(inbox.name(of:))
        } else {
            files = []
            unmarked = retired.sources
        }
        if unmarked.isEmpty, recordGone {
            try? FileManager.default.removeItem(at: receipt(retired.server, retired.session))
        } else if unmarked.count < retired.sources.count {
            var left = retired
            left.sources = unmarked
            try? write(left)
        }
        return files
    }

    /// Receipts still waiting for record removal or shared photo cleanup.
    func retired() -> [Retired] {
        let names = (try? FileManager.default.contentsOfDirectory(atPath: directory.path(percentEncoded: false))) ?? []
        return names.filter { $0.hasSuffix(Self.receipt) }.compactMap { name in
            (try? Data(contentsOf: directory.appending(path: name)))
                .flatMap { try? JSONDecoder().decode(Retired.self, from: $0) }
        }
    }

    /// Marks again the photos of a start retired earlier: gives their
    /// files, for a caller that also claims and unlinks them.
    func retry(_ retired: Retired) -> [URL] {
        do {
            guard let data = try readIfPresent(receipt(retired.server, retired.session)),
                  try JSONDecoder().decode(Retired.self, from: data) == retired else { return [] }
            let gone = try removeSurvivingRecord(retired)
            return finish(retired, recordGone: gone)
        } catch { return [] }
    }

    private func removeSurvivingRecord(_ retired: Retired) throws -> Bool {
        guard let head = try head(retired.server, retired.session) else { return true }
        // A legacy receipt cannot identify a surviving record.
        guard let input = retired.firstInput, let fingerprint = retired.fingerprint else { return false }
        // The old record is gone if a newer draft replaced it at the same path.
        guard head.firstInput == input, head.fingerprint == fingerprint else { return true }
        return removeVerified(retired.server, retired.session)
    }

    /// Of a start's record, only what retiring it needs: its photo bytes
    /// are parsed past, never decoded.
    private struct Head: Decodable {
        let server: URL
        let session: String
        let firstInput: String
        let pairing: String?
        let sources: [String?]
        let at: Date
        var fingerprint = ""
        var ref: SessionRef {
            SessionRef(server: server, id: session)
        }

        enum CodingKeys: String, CodingKey { case server, session, firstInput, pairing, sources, at }

        static func read(_ data: Data) throws -> Self {
            struct Envelope: Decodable { let payload: Head }
            let decoder = JSONDecoder()
            var head = try (try? decoder.decode(Envelope.self, from: data))?.payload
                ?? decoder.decode(Head.self, from: data)
            head.fingerprint = digest(data)
            return head
        }

        static func digest(_ data: Data) -> String {
            SHA256.hash(data: data).withUnsafeBytes(Hex.encode)
        }
    }

    private func readIfPresent(_ url: URL) throws -> Data? {
        do { return try Data(contentsOf: url) } catch {
            let error = error as NSError
            if error.domain == NSCocoaErrorDomain, error.code == NSFileReadNoSuchFileError {
                return nil
            }
            throw error
        }
    }

    private func head(_ server: URL, _ session: String) throws -> Head? {
        guard let data = try readIfPresent(file(server, session)) else { return nil }
        let head = try Head.read(data)
        guard head.server == server, head.session == session else {
            throw CocoaError(.fileReadCorruptFile)
        }
        return head
    }

    private func recordIsAbsent(_ server: URL, _ session: String) throws -> Bool {
        do {
            _ = try FileManager.default.attributesOfItem(atPath: file(server, session).path(percentEncoded: false))
            return false
        } catch {
            let error = error as NSError
            if error.domain == NSCocoaErrorDomain,
               error.code == NSFileReadNoSuchFileError || error.code == NSFileNoSuchFileError
            {
                return true
            }
            throw error
        }
    }

    private func write(_ retired: Retired) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try JSONEncoder().encode(retired).write(
            to: receipt(retired.server, retired.session),
            options: .atomic
        )
    }

    /// The start's message is kept elsewhere now, or it never reached
    /// the server, or the person put it back in the draft.
    func remove(server: URL, session: String) {
        _ = removeVerified(server, session)
    }

    private static let record = ".json"
    private static let receipt = ".retired"

    private func file(_ server: URL, _ session: String) -> URL {
        files.manifest(SessionRef(server: server, id: session))
    }

    private func receipt(_ server: URL, _ session: String) -> URL {
        file(server, session).deletingPathExtension().appendingPathExtension("retired")
    }
}

@MainActor
extension PendingStarts {
    /// The oldest pending start this app may offer: on a machine paired
    /// here now, under the pairing it was sent on, and not handed off
    /// yet. One whose first message `FirstInputs` already keeps was
    /// handed off before the app ended: its record and shared files go,
    /// and the session's own recovery offers that message, once.
    /// A matching handoff retires before unlinking. Shared files are
    /// claimed until removed or recorded (#1893).
    func offered(
        in model: SessionsModel, firsts: FirstInputs = .shared, inbox: ShareInbox? = nil,
        cleanup: ShareIntake.Cleanup? = nil
    ) async -> Offer? {
        let inbox = inbox ?? self.inbox
        // Reserve the shares on the main actor before waiting for disk. A failed
        // receipt keeps the files claimed here and leaves the inbox intact.
        func clean(_ names: [String], after commit: @escaping @Sendable () async -> Bool) async {
            guard let inbox, !names.isEmpty else {
                _ = await commit()
                return
            }
            await ShareIntake.retire(names.map(inbox.file(named:))) { files in
                guard await commit() else { return files }
                if let cleanup {
                    return await cleanup(files)
                }
                return await Task.detached { inbox.acknowledge(files) }.value
            }.value
        }
        for retired in await retired() {
            await clean(retired.sources) { await !self.retry(retired).isEmpty }
        }
        for head in await candidates() {
            guard let client = model.client(for: head.server), let pairing = head.pairing,
                  client.endpoint.pairing == pairing else { continue }
            let handedOff = await firsts.keeps(head.firstInput, at: head.ref, pairing: pairing)
            guard model.client(for: head.server)?.endpoint == client.endpoint else { continue }
            if handedOff {
                await clean(head.sources.compactMap(\.self)) { await self.retireHandoff(head) }
            } else if let start = await load(head), model.client(for: head.server)?.endpoint == client.endpoint {
                return Offer(start: start, endpoint: client.endpoint, fingerprint: head.fingerprint)
            }
        }
        return nil
    }
}
