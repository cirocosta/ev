import CryptoKit
import EvKit
import Foundation

/// The message a session was started with, kept on the phone from the
/// moment the session exists until its server has it (#1566). The page
/// that sends it may never get to: the system can end the app between
/// the start and the send. Opening the session again sends it once more
/// under the same id, which the server knows if it already has it.
/// After a relaunch it is never sent on its own: the person sends it or
/// discards it, since by then the session may be another one under the
/// same id.
struct FirstInput: Codable, Hashable {
    let id: String
    let text: String
    /// Its images once uploaded to the session (#1568).
    var attachments: [Attachment] = []
    /// Its images before they reach the session: a start keeps them from
    /// the moment the session exists, so an app ended before the upload
    /// still has them to offer.
    var photos: [StagedPhoto] = []

    init(id: String, text: String, attachments: [Attachment] = [], photos: [StagedPhoto] = []) {
        self.id = id
        self.text = text
        self.attachments = attachments
        self.photos = photos
    }

    /// A file kept before images could be attached has none.
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        text = try c.decode(String.self, forKey: .text)
        attachments = try c.decodeIfPresent([Attachment].self, forKey: .attachments) ?? []
        photos = try c.decodeIfPresent([StagedPhoto].self, forKey: .photos) ?? []
    }

    /// Nothing to send: no words, and no image either way.
    var isEmpty: Bool {
        text.isEmpty && attachments.isEmpty && photos.isEmpty
    }
}

/// An image picked for a first message, as it will be uploaded.
struct StagedPhoto: Codable, Hashable {
    let bytes: Data
    let mime: String
}

/// One small file per session, written before the start lets go of its
/// draft: a write that returned is on disk when the process is killed,
/// which a preference, flushed later by another process, may not be.
/// An actor, so a write, a read and a removal never overlap, and none
/// of it runs on the main actor. Only a start, the first send's outcome
/// and opening a session touch it.
actor FirstInputs {
    static let shared = FirstInputs(directory: URL.applicationSupportDirectory.appending(path: "first-inputs"))

    /// What a start kept, for which session, and when.
    struct Kept: Codable, Equatable {
        let server: URL
        let session: String
        let input: FirstInput
        let at: Date
    }

    private let directory: URL

    #if DEBUG
        /// Where a test stops the first send, to end the app there:
        /// `send`, before it goes; `receipt`, after the server took it.
        static let hold = ProcessInfo.processInfo.environment["EV_FIRST_INPUT_HOLD"]
    #endif

    init(directory: URL) {
        self.directory = directory
    }

    /// The id a start's first message goes under, and whether it is kept
    /// on disk: only then may the start let go of its draft. A start with
    /// no message, as one by voice, keeps nothing.
    func start(_ text: String, photos: [StagedPhoto] = [], for ref: SessionRef) -> (id: String, kept: Bool) {
        let id = EvID.make()
        let input = FirstInput(id: id, text: text, photos: photos)
        guard !input.isEmpty else { return (id, true) }
        do {
            try keep(input, for: ref)
            return (id, true)
        } catch {
            return (id, false)
        }
    }

    /// Writes `input` for the session at `ref`; on disk when it returns.
    func keep(_ input: FirstInput, for ref: SessionRef, now: Date = .now) throws {
        let kept = Kept(server: ref.server, session: ref.id, input: input, at: now)
        let data = try JSONEncoder().encode(kept)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try data.write(to: file(for: ref), options: .atomic)
    }

    /// What a start kept for the session at `ref` and has yet to send.
    /// It stays until the person sends or discards it, or the server is
    /// seen to have it: never dropped on a timer they cannot see.
    func pending(_ ref: SessionRef) -> Kept? {
        guard let data = try? Data(contentsOf: file(for: ref)),
              let kept = try? JSONDecoder().decode(Kept.self, from: data),
              kept.server == ref.server, kept.session == ref.id
        else { return nil }
        return kept
    }

    /// The images of input `id` reached the session as `attachments`:
    /// kept by their refs from now on, not their bytes. Only while the
    /// file still holds that input, not a newer start's.
    func attach(_ attachments: [Attachment], to id: String, at ref: SessionRef) throws {
        guard let kept = pending(ref), kept.input.id == id else { return }
        let input = FirstInput(id: id, text: kept.input.text, attachments: attachments)
        try keep(input, for: ref, now: kept.at)
    }

    /// The input `id` of the session at `ref` needs keeping no more: the
    /// server has it, refused it, or the person has it back. Its file
    /// goes only if it still holds that input, not a newer start's.
    func settle(_ id: String, at ref: SessionRef) {
        guard let data = try? Data(contentsOf: file(for: ref)),
              let kept = try? JSONDecoder().decode(Kept.self, from: data), kept.input.id == id
        else { return }
        try? FileManager.default.removeItem(at: file(for: ref))
    }

    private func file(for ref: SessionRef) -> URL {
        let digest = SHA256.hash(data: Data("\(ref.server.absoluteString)\n\(ref.id)".utf8))
        return directory.appending(path: digest.withUnsafeBytes(Hex.encode) + ".json")
    }
}
