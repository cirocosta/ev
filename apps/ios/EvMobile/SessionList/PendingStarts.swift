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
    let photos: [StagedPhoto]
    /// Each photo's shared file in the inbox (`ShareInbox.name(of:)`),
    /// so a start kept after a relaunch can still acknowledge it.
    let sources: [String?]
    /// Empty for a folder of its own.
    let repositories: [EvClient.Repository]
    let issues: [EvClient.GitHubIssueInput]
    let project: String?
    let projectID: String?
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
        var attempt = Attempt(machine: server, id: session, place: place, project: project)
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

/// One small file per pending start, written before the request goes.
actor PendingStarts {
    static let shared = PendingStarts(directory: URL.applicationSupportDirectory.appending(path: "pending-starts"))

    #if DEBUG
        /// Where a test stops a photo start, to end the app there:
        /// `create`, before its request; `upload`, after the session
        /// exists and before its photos go up.
        static let hold = ProcessInfo.processInfo.environment["EV_START_HOLD"]
    #endif

    private let directory: URL
    /// Where the starts' shared photos are.
    nonisolated let inbox: ShareInbox?

    init(directory: URL, inbox: ShareInbox? = ShareInbox()) {
        self.directory = directory
        self.inbox = inbox
    }

    /// On disk when it returns.
    func save(_ start: PendingStart) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try JSONEncoder().encode(start).write(to: file(start.server, start.session), options: .atomic)
    }

    /// Every start still pending, oldest first; one retired, whose
    /// record could not be deleted, is not.
    func all() -> [PendingStart] {
        let names = (try? FileManager.default.contentsOfDirectory(atPath: directory.path(percentEncoded: false))) ?? []
        let retired = Set(names.filter { $0.hasSuffix(Self.receipt) }.map { $0.dropLast(Self.receipt.count) })
        return names.compactMap { name in
            guard name.hasSuffix(Self.record), !retired.contains(name.dropLast(Self.record.count)),
                  let data = try? Data(contentsOf: directory.appending(path: name)) else { return nil }
            return try? JSONDecoder().decode(PendingStart.self, from: data)
        }
        .sorted { $0.at < $1.at }
    }

    /// The first message `input` of the session reached the server, or
    /// the person discarded it: the start that handed it off is done.
    /// False when the start could not be retired: the caller keeps its
    /// own record of the input, or the two would disagree after a
    /// relaunch and the start be offered again (#1893).
    func settle(server: URL, session: String, input: String) -> Bool {
        guard let head = head(server, session), head.firstInput == input else { return true }
        return retire(head) != nil
    }

    /// What a start's retirement keeps until its shared photos are safe
    /// (#1893): which start it was and the photos' names in the inbox. It
    /// is small, and once written it is what says the start is retired:
    /// the start with its photo bytes is never written again.
    struct Retired: Codable, Equatable {
        let server: URL
        let session: String
        var sources: [String]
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
        guard let head = head(server, session) else { return [] }
        guard (input == nil || head.firstInput == input), (pairing == nil || head.pairing == pairing) else { return nil }
        return retire(head)
    }

    private func retire(_ head: Head) -> [URL]? {
        let names = head.sources.compactMap(\.self)
        guard let inbox, !names.isEmpty else {
            try? FileManager.default.removeItem(at: file(head.server, head.session))
            return []
        }
        let retired = Retired(server: head.server, session: head.session, sources: names)
        guard (try? write(retired)) != nil else { return nil }
        try? FileManager.default.removeItem(at: file(head.server, head.session))
        return mark(retired, in: inbox)
    }

    /// Marks a retired start's photos, and drops its receipt once all
    /// are marked or gone; gives their files.
    private func mark(_ retired: Retired, in inbox: ShareInbox) -> [URL] {
        let files = retired.sources.map(inbox.file(named:))
        let unmarked = inbox.mark(files).compactMap(inbox.name(of:))
        if unmarked.isEmpty {
            try? FileManager.default.removeItem(at: file(retired.server, retired.session, Self.receipt))
        } else if unmarked.count < retired.sources.count {
            var left = retired
            left.sources = unmarked
            try? write(left)
        }
        return files
    }

    /// The retired starts whose photos are not all marked yet.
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
        inbox.map { mark(retired, in: $0) } ?? []
    }

    /// Of a start's record, only what retiring it needs: its photo bytes
    /// are parsed past, never decoded.
    private struct Head: Decodable {
        let server: URL
        let session: String
        let firstInput: String
        let pairing: String?
        let sources: [String?]
    }

    private func head(_ server: URL, _ session: String) -> Head? {
        (try? Data(contentsOf: file(server, session))).flatMap { try? JSONDecoder().decode(Head.self, from: $0) }
    }

    private func write(_ retired: Retired) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try JSONEncoder().encode(retired).write(
            to: file(retired.server, retired.session, Self.receipt),
            options: .atomic
        )
    }

    /// The start's message is kept elsewhere now, or it never reached
    /// the server, or the person put it back in the draft.
    func remove(server: URL, session: String) {
        try? FileManager.default.removeItem(at: file(server, session))
    }

    private static let record = ".json"
    private static let receipt = ".retired"

    private func file(_ server: URL, _ session: String, _ suffix: String = PendingStarts.record) -> URL {
        let digest = SHA256.hash(data: Data("\(server.absoluteString)\n\(session)".utf8))
        return directory.appending(path: digest.withUnsafeBytes(Hex.encode) + suffix)
    }
}

@MainActor
extension PendingStarts {
    /// The oldest pending start this app may offer: on a machine paired
    /// here now, under the pairing it was sent on, and not handed off
    /// yet. One whose first message `FirstInputs` already keeps was
    /// handed off before the app ended: its record and shared files go,
    /// and the session's own recovery offers that message, once.
    /// The shared files go as a page's acknowledgement does (#1893):
    /// claimed before anything is awaited, so no page takes them back,
    /// and one neither removed nor recorded stays taken.
    func offered(
        in model: SessionsModel, firsts: FirstInputs = .shared, inbox: ShareInbox? = nil,
        cleanup: ShareIntake.Cleanup? = nil
    ) async -> (PendingStart, EvClient)? {
        let inbox = inbox ?? self.inbox
        func claim(_ names: [String]) -> Task<Void, Never>? {
            inbox.map { inbox in
                ShareIntake.retire(
                    names.map(inbox.file(named:)),
                    cleanup: cleanup ?? { files in await Task.detached { inbox.acknowledge(files) }.value }
                )
            }
        }
        // a retired start is never offered for its input: its photos are
        // claimed in this process and marked again.
        for retired in await retired() {
            let claimed = claim(retired.sources)
            await retry(retired)
            await claimed?.value
        }
        for start in await all() {
            guard let client = model.client(for: start.server), client.endpoint.pairing == start.pairing else {
                continue
            }
            let ref = SessionRef(server: start.server, id: start.session)
            guard let kept = await firsts.pending(ref, pairing: start.pairing), kept.input.id == start.firstInput
            else { return (start, client) }
            // claimed in this process at once, retired on disk, then
            // unlinked.
            let claimed = claim(start.sources.compactMap(\.self))
            await retire(server: start.server, session: start.session)
            await claimed?.value
        }
        return nil
    }
}
