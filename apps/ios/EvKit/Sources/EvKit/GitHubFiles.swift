import Foundation

public extension GitHub {
    /// A file a pull request changes, with its patch when the server
    /// sends one: none for a binary file or one too large to show.
    struct PullFile: Identifiable, Hashable, Decodable, Sendable {
        public var filename: String
        /// `added`, `removed`, `modified`, `renamed`, `copied`, `changed`.
        public var status: String
        public var additions: Int
        public var deletions: Int
        public var previousFilename: String?
        public var patch: String?

        public var id: String {
            filename
        }

        public init(
            filename: String, status: String, additions: Int, deletions: Int,
            previousFilename: String? = nil, patch: String? = nil
        ) {
            self.filename = filename
            self.status = status
            self.additions = additions
            self.deletions = deletions
            self.previousFilename = previousFilename
            self.patch = patch
        }
    }

    /// A page of a pull request's files, and the page after it.
    struct PullFiles: Decodable, Sendable {
        public var files: [PullFile]
        public var next: Int?
    }
}
