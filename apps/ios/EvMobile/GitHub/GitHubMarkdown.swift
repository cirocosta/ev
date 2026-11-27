import EvKit
import Foundation

/// Link destinations in a GitHub discussion. Use the item's own web origin
/// so repository references work with GitHub Enterprise as well.
struct GitHubMarkdown {
    let page: URL?
    private let repository: GitHub.Repository

    init(address: String?, repository: GitHub.Repository, kind: GitHub.Kind, number: Int) {
        self.repository = repository
        let segment = kind == .issue ? "issues" : "pull"
        if let url = address.flatMap({ URL(string: $0) }), Self.isWebURL(url),
           url.pathComponents.map({ $0.lowercased() }) == [
               "/", repository.owner.lowercased(), repository.name.lowercased(), segment, String(number),
           ]
        {
            page = url
        } else {
            page = nil
        }
    }

    static func isWebURL(_ url: URL) -> Bool {
        (url.scheme == "https" || url.scheme == "http") && url.host?.isEmpty == false &&
            url.user == nil && url.password == nil
    }

    private static let reference = try? NSRegularExpression(
        pattern: #"(?<![\w/#@.-])(?:([a-zA-Z0-9-]+)/([a-zA-Z0-9_.-]+))?#([1-9][0-9]*)(?![\w/#-])"#
    )

    func addReferences(to attributed: inout AttributedString) {
        guard let reference = Self.reference, let page, let origin = URL(string: "/", relativeTo: page)?.absoluteURL,
              attributed.characters.contains("#")
        else { return }

        let text = String(attributed.characters)
        let protected = attributed.runs.filter {
            $0.link != nil || $0.inlinePresentationIntent?.contains(.code) == true
        }.map(\.range)
        var protectedIndex = protected.startIndex

        for match in reference.matches(in: text, range: NSRange(text.startIndex..., in: text)) {
            guard let hit = Range(match.range, in: text),
                  let lower = AttributedString.Index(hit.lowerBound, within: attributed),
                  let upper = AttributedString.Index(hit.upperBound, within: attributed),
                  let number = Range(match.range(at: 3), in: text).flatMap({ Int(text[$0]) })
            else { continue }

            while protectedIndex < protected.endIndex, protected[protectedIndex].upperBound <= lower {
                protectedIndex += 1
            }
            guard protectedIndex == protected.endIndex || protected[protectedIndex].lowerBound >= upper
            else { continue }

            let owner = Range(match.range(at: 1), in: text).map { String(text[$0]) } ?? repository.owner
            let name = Range(match.range(at: 2), in: text).map { String(text[$0]) } ?? repository.name
            guard name != ".", name != ".." else { continue }
            attributed[lower ..< upper].link = origin
                .appending(path: owner)
                .appending(path: name)
                .appending(path: "issues")
                .appending(path: String(number))
        }
    }

    static func task(_ text: String) -> (checked: Bool, label: String)? {
        let content = text.drop(while: \.isWhitespace)
        let marker = content.prefix(3)
        guard marker.count == 3, marker.first == "[", marker.last == "]",
              let state = marker.dropFirst().first, state.isWhitespace || state == "x" || state == "X",
              content.dropFirst(3).first?.isWhitespace != false
        else { return nil }
        return (!state.isWhitespace, String(content.dropFirst(3).drop(while: \.isWhitespace)))
    }
}
