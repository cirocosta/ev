import Foundation

public extension GitHub {
    /// A file a pull request changes, with its patch when the server has
    /// one to give.
    struct PullFile: Identifiable, Hashable, Decodable, Sendable {
        public var path: String
        public var previousPath: String?
        /// `added`, `removed`, `modified`, `renamed`, `copied`, `changed`.
        public var status: String
        public var additions: Int
        public var deletions: Int
        public var patch: String?
        /// `available`, `too_large` (dropped whole), or `unavailable`
        /// (binary, or a change without hunks).
        public var patchState: String

        public var id: String {
            path
        }

        public init(
            path: String, status: String, additions: Int, deletions: Int,
            previousPath: String? = nil, patch: String? = nil, patchState: String? = nil
        ) {
            self.path = path
            self.status = status
            self.additions = additions
            self.deletions = deletions
            self.previousPath = previousPath
            self.patch = patch
            self.patchState = patchState ?? (patch == nil ? "unavailable" : "available")
        }
    }

    /// A page of a pull request's files: the pull request's totals, the
    /// commits the diff is between, and the page after this one.
    struct PullFiles: Decodable, Sendable {
        public var items: [PullFile]
        public var next: Int?
        public var changedFiles: Int
        public var additions: Int
        public var deletions: Int
        /// The head the diff was read at: a comment on a line names it.
        public var headSha: String
        public var baseSha: String
    }
}
