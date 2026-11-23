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
    public static let revision = 3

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
}
