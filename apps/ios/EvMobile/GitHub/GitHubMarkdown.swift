import EvKit
import Foundation

/// Link destinations in a GitHub discussion. Use the item's own web origin
/// so repository references work with GitHub Enterprise as well.
struct GitHubMarkdown: Sendable {
    let page: URL?
    let previews: EvClient?
    let repository: GitHub.Repository
    let kind: GitHub.Kind
    let number: Int
    let imagePreviews: EvClient?
    let imageViewer: String?
    let liveInlineRevisions: [Int: String]?

    init(
        address: String?, repository: GitHub.Repository, kind: GitHub.Kind, number: Int,
        previews: EvClient? = nil, imagePreviews: EvClient? = nil, imageViewer: String? = nil,
        liveInlineRevisions: [Int: String]? = nil
    ) {
        self.repository = repository
        self.kind = kind
        self.number = number
        self.imagePreviews = imagePreviews
        self.imageViewer = imageViewer
        self.liveInlineRevisions = liveInlineRevisions
        self.previews = previews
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

    /// Prime the start of each discussion section after the page appears.
    /// Stop at a fixed count and byte cost even for a large discussion.
    static func discussionHead(_ detail: GitHub.Detail) -> [String] {
        let reviews = (detail.reviews ?? []).prefix(4).compactMap(\.body)
        let threads = (detail.threads ?? []).prefix(4).flatMap { $0.comments.prefix(3).map(\.body) }
        let comments = detail.comments.prefix(8).map(\.body)
        var remaining = 128 << 10
        return (reviews + threads + comments).filter { body in
            let bytes = body.utf8.count
            guard bytes > 0, bytes <= remaining else { return false }
            remaining -= bytes
            return true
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

/// IDs are local to one Markdown body. A unique summary survives content
/// edits. Ambiguous sections use their body to avoid opening a different
/// section after a reorder.
struct GitHubMarkdownRow: Identifiable, Sendable {
    enum RowID: Hashable, Sendable {
        case markdown(Int)
        case disclosure(DisclosureID, occurrence: Int)
    }

    struct DisclosureID: Hashable, Sendable {
        let summary: String?
        let ambiguousSource: String?
    }

    let id: RowID
    let block: GitHubMarkdownBlock
    var gap: CGFloat?

    static func rows(_ source: String, splitLargeBlocks: Bool = false) -> [Self] {
        let blocks = GitHubMarkdownBlock.cached(source)
        var rows: [Self] = []
        rows.reserveCapacity(blocks.count)
        var summaries: [String: Int] = [:]
        for case let .disclosure(summary?, _, _) in blocks {
            summaries[summary, default: 0] += 1
        }
        var occurrences: [DisclosureID: Int] = [:]
        for block in blocks {
            switch block {
            case let .disclosure(summary, source, _):
                let ambiguous = summary.flatMap { summaries[$0] } != 1
                let id = DisclosureID(summary: summary, ambiguousSource: ambiguous ? source : nil)
                let index = occurrences[id, default: 0]
                occurrences[id] = index + 1
                rows.append(Self(id: .disclosure(id, occurrence: index), block: block))
            case let .markdown(markdown) where splitLargeBlocks:
                for row in FeedLine.markdownRows(of: markdown) {
                    rows.append(Self(id: .markdown(rows.count), block: .markdown(row.block), gap: row.gap))
                }
            case .markdown:
                rows.append(Self(id: .markdown(rows.count), block: block))
            }
        }
        return rows
    }
}
