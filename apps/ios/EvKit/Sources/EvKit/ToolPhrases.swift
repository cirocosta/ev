import Foundation

/// A phrase and the run it was made for. A row of the feed is one view
/// over the life of a run that grows: a phrase held without its run's key
/// would go on labelling the calls that joined it later.
public struct RunPhrase: Equatable, Sendable {
    public let key: String
    public let text: String

    public init(key: String, text: String) {
        self.key = key
        self.text = text
    }

    /// The phrase, when it is of the run `key`; nil for any other run and
    /// for a run that has no key yet.
    public func text(of key: String?) -> String? {
        key == self.key ? text : nil
    }
}

/// The phrases kept on disk, with the revision of what made them.
public enum PhraseFile {
    /// Counts up when the prompt, what it is given, or what a phrase is
    /// checked against changes: a phrase made under the old policy would
    /// be a cache hit that the new one never gets to replace. The file can
    /// be made again, so one of another revision is simply not read.
    /// 2: the agent's words after the run go into the prompt, and the key
    /// names their record.
    /// 3: the key names the server and the session, and each phrase the
    /// prompt it was made from.
    /// 4: runs with failed, interrupted, or unresolved calls keep the tally.
    public static let revision = 4

    /// A phrase, and the fingerprint of the prompt that made it (see
    /// `ToolDigest.fingerprint`).
    public struct Entry: Codable, Equatable, Sendable {
        public var text: String
        public var prompt: String

        public init(text: String, prompt: String) {
            self.text = text
            self.prompt = prompt
        }
    }

    private struct Kept: Codable {
        var revision: Int
        var phrases: [String: Entry]
    }

    /// The phrases in a file's bytes, when the file is of `revision`.
    /// A file of another revision, or of the flat shape from before
    /// phrases had one, holds none.
    public static func phrases(in data: Data, revision: Int = revision) -> [String: Entry] {
        guard let kept = try? JSONDecoder().decode(Kept.self, from: data), kept.revision == revision else {
            return [:]
        }
        return kept.phrases
    }

    /// The bytes of a file that holds `phrases`.
    public static func data(_ phrases: [String: Entry], revision: Int = revision) -> Data? {
        try? JSONEncoder().encode(Kept(revision: revision, phrases: phrases))
    }

    /// Writes the phrases to their file, one snapshot at a time. Replacing
    /// the file whole is not enough: two writes at once can finish in
    /// either order, and the older snapshot win. So one task owns the
    /// writes: a snapshot that comes while it writes waits, in place of
    /// any that waited before it, and the newest is written last.
    @MainActor
    public final class Writer {
        public typealias Write = @Sendable ([String: Entry]) async -> Void
        private let write: Write
        private var next: [String: Entry]?
        private var writing: Task<Void, Never>?

        public init(write: @escaping Write) {
            self.write = write
        }

        /// Writes to `file`, whole or not at all, off the main actor.
        public convenience init(file: URL) {
            self.init { phrases in
                await Task.detached(priority: .utility) {
                    try? PhraseFile.data(phrases)?.write(to: file, options: .atomic)
                }.value
            }
        }

        public func commit(_ phrases: [String: Entry]) {
            next = phrases
            guard writing == nil else { return }
            writing = Task {
                while let phrases = next {
                    next = nil
                    await write(phrases)
                }
                writing = nil
            }
        }

        /// Returns once every snapshot committed so far is on disk.
        public func written() async {
            await writing?.value
        }
    }
}
