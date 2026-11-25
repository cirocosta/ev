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
/// Only a start, the first send's outcome and opening a session touch it.
@MainActor
final class FirstInputs {
    static let shared = FirstInputs(directory: URL.applicationSupportDirectory.appending(path: "first-inputs"))

    private struct Entry: Codable {
        let server: URL
        let session: String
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

    nonisolated init(directory: URL) {
        self.directory = directory
    }

    /// The id a start's first message goes under, and whether it is kept
    /// on disk: only then may the start let go of its draft. A start with
    /// no message, as one by voice, keeps nothing.
    func start(_ text: String, for ref: SessionRef) async -> (id: String, kept: Bool) {
        let id = EvID.make()
        guard !text.isEmpty else { return (id, true) }
        do {
            try await keep(FirstInput(id: id, text: text), for: ref)
            return (id, true)
        } catch {
            return (id, false)
        }
    }

    /// Writes `input` for the session at `ref`, off the main actor, and
    /// returns once it is on disk.
    func keep(_ input: FirstInput, for ref: SessionRef, now: Date = .now) async throws {
        let data = try JSONEncoder().encode(Entry(server: ref.server, session: ref.id, input: input, at: now))
        let (directory, file) = (directory, file(for: ref))
        try await Task.detached(priority: .userInitiated) {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            try data.write(to: file, options: .atomic)
        }.value
    }

    /// The first message the session at `ref` has yet to be sent, if any.
    func pending(_ ref: SessionRef, now: Date = .now) -> FirstInput? {
        guard let data = try? Data(contentsOf: file(for: ref)),
              let entry = try? JSONDecoder().decode(Entry.self, from: data),
              entry.server == ref.server, entry.session == ref.id
        else { return nil }
        guard now.timeIntervalSince(entry.at) < Self.lifetime else {
            try? FileManager.default.removeItem(at: file(for: ref))
            return nil
        }
        return entry.input
    }

    /// The server has the input `id` of the session at `ref`, or said it
    /// never will: its file goes, if it still holds that input.
    func settle(_ id: String, at ref: SessionRef) async {
        let file = file(for: ref)
        await Task.detached(priority: .utility) {
            guard let data = try? Data(contentsOf: file),
                  let entry = try? JSONDecoder().decode(Entry.self, from: data), entry.input.id == id
            else { return }
            try? FileManager.default.removeItem(at: file)
        }.value
    }

    private func file(for ref: SessionRef) -> URL {
        let digest = SHA256.hash(data: Data("\(ref.server.absoluteString)\n\(ref.id)".utf8))
        return directory.appending(path: digest.map { String(format: "%02x", $0) }.joined() + ".json")
    }
}
