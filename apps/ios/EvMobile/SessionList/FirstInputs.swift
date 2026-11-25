import CryptoKit
import EvKit
import Foundation

/// The message a session was started with, kept on the phone from the
/// moment the session exists until its server has it (#1566). The page
/// that sends it may never get to: the system can end the app between
/// the start and the send. Opening the session again sends it once more
/// under the same id, which the server knows if it already has it.
struct FirstInput: Codable, Hashable {
    let id: String
    let text: String
}

/// One small file per session, written before the start lets go of its
/// draft: a write that returned is on disk when the process is killed,
/// which a preference, flushed later by another process, may not be.
/// An actor, so a write, a read and a removal never overlap, and none
/// of it runs on the main actor. Only a start, the first send's outcome
/// and opening a session touch it.
actor FirstInputs {
    static let shared = FirstInputs(directory: URL.applicationSupportDirectory.appending(path: "first-inputs"))

    /// What a start kept: the message, and the incarnation of the session
    /// it was made for, so it is never sent to a session made since under
    /// the same id.
    struct Kept: Codable, Equatable {
        let server: URL
        let session: String
        let incarnation: String
        let input: FirstInput
        let at: Date
    }

    private let directory: URL
    /// A start older than this is not sent again: the person has moved
    /// on, and a prompt sent a day late would surprise them.
    static let lifetime: TimeInterval = 24 * 60 * 60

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
    func start(_ text: String, for ref: SessionRef, incarnation: String) -> (id: String, kept: Bool) {
        let id = EvID.make()
        guard !text.isEmpty else { return (id, true) }
        do {
            try keep(FirstInput(id: id, text: text), for: ref, incarnation: incarnation)
            return (id, true)
        } catch {
            return (id, false)
        }
    }

    /// Writes `input` for the session at `ref`; on disk when it returns.
    func keep(_ input: FirstInput, for ref: SessionRef, incarnation: String, now: Date = .now) throws {
        let kept = Kept(server: ref.server, session: ref.id, incarnation: incarnation, input: input, at: now)
        let data = try JSONEncoder().encode(kept)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try data.write(to: file(for: ref), options: .atomic)
    }

    /// What a start kept for the session at `ref` and has yet to send.
    func pending(_ ref: SessionRef, now: Date = .now) -> Kept? {
        guard let data = try? Data(contentsOf: file(for: ref)),
              let kept = try? JSONDecoder().decode(Kept.self, from: data),
              kept.server == ref.server, kept.session == ref.id
        else { return nil }
        guard now.timeIntervalSince(kept.at) < Self.lifetime else {
            try? FileManager.default.removeItem(at: file(for: ref))
            return nil
        }
        return kept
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
        return directory.appending(path: digest.map { String(format: "%02x", $0) }.joined() + ".json")
    }
}
