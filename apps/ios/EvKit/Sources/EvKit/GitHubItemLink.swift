import Foundation

public extension GitHub {
    /// An issue or pull request named by its address on github.com, as a
    /// reply links to it. Read from the address alone: a link's words, or
    /// the session's own repository, may name something else.
    struct ItemLink: Hashable, Sendable {
        public let repository: Repository
        public let kind: Kind
        public let number: Int

        /// `https://github.com/{owner}/{repo}/issues/{n}` or `/pull/{n}`,
        /// the item itself. Nil for any other address, so it keeps its
        /// ordinary way out: a tab such as a pull request's files, a
        /// comment's fragment or a query names a place ev's item page would
        /// not land on, and the browser does.
        public init?(_ url: URL) {
            guard url.scheme?.lowercased() == "https",
                  let host = url.host()?.lowercased(), host == "github.com" || host == "www.github.com",
                  url.port == nil, url.user() == nil, url.password() == nil,
                  url.query() == nil, url.fragment() == nil
            else { return nil }
            let parts = url.path(percentEncoded: false).split(separator: "/").map(String.init)
            guard parts.count == 4, Self.isName(parts[0]), Self.isName(parts[1]) else { return nil }
            switch parts[2] {
            case "issues": kind = .issue
            case "pull", "pulls": kind = .pull
            default: return nil
            }
            guard parts[3].allSatisfy(\.isASCII), parts[3].allSatisfy(\.isNumber),
                  let number = Int(parts[3]), number > 0
            else { return nil }
            repository = Repository(owner: parts[0], name: parts[1])
            self.number = number
        }

        /// GitHub's own characters for an owner or a repository's name.
        private static func isName(_ part: String) -> Bool {
            !part.isEmpty && part != "." && part != ".."
                && part.unicodeScalars.allSatisfy {
                    $0.isASCII && (CharacterSet.alphanumerics.contains($0) || "-_.".unicodeScalars.contains($0))
                }
        }
    }
}
